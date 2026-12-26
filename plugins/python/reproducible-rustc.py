#!/usr/bin/env python3
"""Normalize only RustPython 0.6's wall-clock-dependent VM version strings."""
import os
import sys

# Its published build.rs falls back to the current time without Git history
# and doesn't honor SOURCE_DATE_EPOCH. Do not patch the VM or touch Cargo's cache.
if os.environ.get('CARGO_PKG_NAME') == 'rustpython-vm' and 'RUSTPYTHON_BUILD_INFO' in os.environ:
    os.environ.update(RUSTPYTHON_BUILD_INFO='RustPython 0.6.0 (PCBcraft)',
                      RUSTPYTHON_VERSION_LEFT='3.14.0.alpha (RustPython 0.6.0, PCBcraft)',
                      RUSTPYTHON_GIT_HASH='', RUSTPYTHON_GIT_IDENTIFIER='0.6.0', RUSTPYTHON_GIT_TIMESTAMP='0')
os.execvp(sys.argv[1], sys.argv[1:])
