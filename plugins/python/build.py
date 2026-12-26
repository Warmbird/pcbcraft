"""Build the command component, optionally verifying two clean cores and trap controls."""
import argparse
import gzip
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
TARGET = HERE / 'target'
ARCH = 'wasm32-unknown-unknown'


def guest(directory, *flags):
    cargo_home = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')).resolve()
    options = ['--cfg', 'getrandom_backend="custom"', f'--remap-path-prefix={cargo_home}=/cargo',
               f'--remap-path-prefix={HERE}=/guest', f'--remap-path-prefix={directory}=/build']
    env = dict(os.environ, RUSTC_WRAPPER=str(HERE / 'reproducible-rustc.py'),
               CARGO_ENCODED_RUSTFLAGS='\x1f'.join(options))
    subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'pcbcraft-python',
                    '--target', ARCH, '--target-dir', directory, *flags], cwd=HERE, env=env, check=True)
    return directory / ARCH / 'release' / 'pcbcraft_python.wasm'


def build(verify):
    subprocess.run(['cargo', 'build', '--locked', '-p', 'snapshot-python', '--target-dir', TARGET],
                   cwd=HERE, check=True)
    tool = TARGET / 'debug' / ('snapshot-python.exe' if os.name == 'nt' else 'snapshot-python')
    out = TARGET / 'verified'
    with tempfile.TemporaryDirectory(dir=TARGET) as temp:
        first = Path(temp) / 'a' if verify else TARGET
        subprocess.run([tool, guest(first), out], check=True)
        for name in ['plain.wasm', 'snapshot.core.wasm', 'plugin.wasm']:
            data = (out / name).read_bytes()
            print(name, 'bytes', len(data), 'gzip', len(gzip.compress(data, mtime=0)),
                  'sha256', hashlib.sha256(data).hexdigest(), flush=True)
        if verify:
            second = Path(temp) / 'b'
            subprocess.run([tool, guest(second), second], check=True)
            for name in ['snapshot.core.wasm', 'plugin.wasm']:
                if (out / name).read_bytes() != (second / name).read_bytes():
                    raise RuntimeError(f'clean builds differ: {name}')
            print('byte-identical clean snapshots and components', flush=True)
            for feature, cause in [('probe-entropy', 'unreachable'), ('probe-host', 'unknown imported function')]:
                core = guest(second, '--features', feature)
                probe = subprocess.run([tool, core, second], stderr=subprocess.PIPE, text=True)
                if not probe.returncode or 'wizer.initialize' not in probe.stderr or cause not in probe.stderr:
                    raise RuntimeError(f'{feature}: expected initialization trap: {probe.stderr}')
                print(feature, 'trapped during initialization', flush=True)
    shutil.copyfile(out / 'plugin.wasm', HERE / 'plugin.wasm')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--verify', action='store_true')
    build(parser.parse_args().verify)
