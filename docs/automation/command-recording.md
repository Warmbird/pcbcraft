# Record and replay project edits

On desktop, save an original copy of the project first. In the open editor,
choose **File → Start Command Recording**, make your edits, and then choose
**File → Stop Command Recording**. Choose **Save Command Recording…** to write
`commands.json`, or discard it. Recording is off by default; it does not save
the project or change whether crash recovery keeps your unsaved edits.
Canceling the picker or choosing an unwritable destination leaves the stopped
recording available to save elsewhere.

Replay without opening a window:

```sh
pcbcraft-cli replay original.pc commands.json replayed.pc
```

A project folder or its entry point can also be the source. Use a new `.pc`
output path. The CLI opens the original read-only and refuses an existing
output. It validates the whole replay before publishing the output.

The recording contains the shared command IDs and parameters, their resulting
revisions, the command API version, SHA-256 hashes of the original and
final canonical project archives, and a random seed for new object IDs. While
recording, each supported edit draws the IDs of objects it creates (for example
the wire pieces left when a moved part is inserted into a wire run) from that
seed, its starting revision and its command ID, and replay draws the same ones.
At export and replay, each command must
produce its recorded revision and the final archive must match the recorded
hash. No changes are applied to the editor or the original files as part of
replay. A recording is not a signed artifact and its parameters can contain
project data; share it only where you would share the project itself.

## Supported edits

This first slice covers project rename (recording the validated, trimmed name up
to the 200-character limit, including multi-byte Unicode names), symbol move,
rotate, mirror and delete, footprint transform and reference offset, and Undo
and Redo of edits made within the recording. These are committed project steps,
not mouse and keyboard events. Read-only actions, previews, canceled gestures
and edits that change nothing are not recorded. Browser recording is not
available.

Choosing **File → Close Project** and confirming closure detaches an active
recording, releases the closed project's base snapshot and clears any unsaved
stopped recording so the next project starts fresh; canceling Close leaves the
open project, its history and the active recording intact. An unsupported
committed edit, or replacing the open project directly without closing (a new
project opening or a save that adopts new metadata), makes the capture
non-exportable rather than silently dropping a change. Undo and Redo can still
reach earlier edits in the editor, but saving the recording refuses any step
that requires history from before Start. The limit is 256 committed edits or 1 MiB
of script data. Replays with a different command API version, different input or
different result are refused, not translated.
