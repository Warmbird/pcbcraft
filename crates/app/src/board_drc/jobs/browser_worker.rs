//! Disposable same-build browser workers. Traps, timeouts and cancellation retire an instance.
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const workers = new Map();
let serial = 0;
export function zone_worker_start(payload, width) {
    if (workers.size >= 2) throw 'Snapshot worker capacity reached';
    const preload = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')];
    const scripts = [...document.querySelectorAll('link[rel="modulepreload"]')];
    const wasm = preload.find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    if (!wasm) throw 'Zone fill worker WASM entry is unavailable';
    const moduleUrl = wasm.href.replace(/_bg\.wasm$/, '.js');
    if (!scripts.some(link => link.href === moduleUrl)) throw 'Zone fill worker module does not match the packaged WASM entry';
    const code = `import init, {pcbcraft_fill_worker, pcbcraft_width_worker} from ${JSON.stringify(moduleUrl)};
        const documents = new Map();
        let params;
        self.onmessage = async event => {
            try {
                if (event.data.kind === 'width') { params = event.data.params; return; }
                if (event.data.kind === 'chunk') {
                    const {path, bytes} = event.data;
                    if (!documents.has(path)) documents.set(path, []);
                    documents.get(path).push(bytes);
                    return;
                }
                await init({module_or_path: ${JSON.stringify(wasm.href)}});
                if (event.data.kind === 'finish') {
                    const text = Object.create(null);
                    for (const [path, chunks] of documents) {
                        text[path] = await new Blob(chunks).text();
                    }
                    self.postMessage({ok:true, value:pcbcraft_width_worker(params, JSON.stringify(text))});
                    return;
                }
                const report = completed => self.postMessage({completed});
                self.postMessage({ok:true, value:pcbcraft_fill_worker(event.data, report)});
            } catch (error) { self.postMessage({ok:false, value:String(error)}); }
        };`;
    const url = URL.createObjectURL(new Blob([code], {type:'text/javascript'}));
    let worker;
    try { worker = new Worker(url, {type:'module'}); }
    catch(error) { URL.revokeObjectURL(url); throw String(error); }
    const id = ++serial;
    const state = {worker,url,result:null,timer:null,completed:0};
    workers.set(id,state);
    const finish = (ok,value) => {
        if (!workers.has(id) || state.result !== null) return;
        clearTimeout(state.timer);worker.terminate();URL.revokeObjectURL(url);
        state.result = (ok?'O':'E') + value;
    };
    worker.onmessage = ({data}) => {
        if (Number.isSafeInteger(data.completed)) {
            if (state.result === null) state.completed = Math.max(state.completed, data.completed);
        } else {
            finish(data.ok,data.value);
        }
    };
    worker.onerror = event => { event.preventDefault();finish(false,event.message || 'Zone fill worker failed'); };
    state.arm = () => { state.timer=setTimeout(()=>finish(false,'Snapshot worker timed out after 30 seconds'),30000); };
    if (!width) state.arm();
    try { worker.postMessage(width ? {kind:'width', params:payload} : payload); } catch(error) { finish(false,String(error)); }
    return id;
}
export function width_worker_chunk(id, path, bytes) {
    const chunk = bytes.slice();
    workers.get(id).worker.postMessage({kind:'chunk', path, bytes:chunk}, [chunk.buffer]);
}
export function width_worker_finish(id) {
    const state = workers.get(id);
    state.arm();
    state.worker.postMessage({kind:'finish'});
}
export function zone_worker_poll(id) {
    const state=workers.get(id);
    if (!state) return 'EZone fill worker was retired';
    if (state.result === null) return null;
    workers.delete(id);return state.result;
}
export function zone_worker_progress(id) {
    return workers.get(id)?.completed ?? 0;
}
export function zone_worker_cancel(id) {
    const state=workers.get(id);if(!state)return;
    clearTimeout(state.timer);state.worker.terminate();URL.revokeObjectURL(state.url);workers.delete(id);
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    fn zone_worker_start(payload: &str, width: bool) -> Result<u32, JsValue>;
    #[wasm_bindgen(catch)]
    fn width_worker_chunk(id: u32, path: &str, bytes: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(catch)]
    fn width_worker_finish(id: u32) -> Result<(), JsValue>;
    fn zone_worker_poll(id: u32) -> Option<String>;
    fn zone_worker_progress(id: u32) -> usize;
    fn zone_worker_cancel(id: u32);
}

/// Start only an isolated worker; inability to start is an error, never foreground fallback.
pub(super) fn start(payload: &str, width: bool) -> Result<u32, String> {
    zone_worker_start(payload, width).map_err(js_error)
}
/// Copy only this bounded fragment, never the WASM memory backing its view.
pub(super) fn chunk(id: u32, path: &str, bytes: &[u8]) -> Result<(), String> {
    width_worker_chunk(id, path, bytes).map_err(js_error)
}
/// The calculation timeout begins after the last document fragment has been sent.
pub(super) fn finish_upload(id: u32) -> Result<(), String> {
    width_worker_finish(id).map_err(js_error)
}
fn js_error(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}
/// Pending work is nonblocking; every terminal result consumes and retires its worker handle.
pub(super) fn poll(id: u32) -> Option<Result<String, String>> {
    zone_worker_poll(id).map(|response| match response.strip_prefix('O') {
        Some(result) => Ok(result.to_owned()),
        None => Err(response.strip_prefix('E').unwrap_or(&response).to_owned()),
    })
}
/// Read the last complete zone count without draining the terminal result.
pub(super) fn progress(id: u32) -> usize {
    zone_worker_progress(id)
}
/// Immediate host cancellation needs no acknowledgement or join from an executing kernel.
pub(super) fn cancel(id: u32) {
    zone_worker_cancel(id);
}
