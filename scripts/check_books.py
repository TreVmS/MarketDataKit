#!/usr/bin/env python3
"""Air-gapped smoke test: two real replay/state modules, rustc + stdlib only. Does not use Cargo or a registry."""
from pathlib import Path
import subprocess
import tempfile

root=Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix="marketdatakit-book-check-") as tmp:
    for module in ("book","diff_book"):
        binary=Path(tmp)/module
        subprocess.run(["rustc","--edition=2021","--test",str(root/"src"/(module+".rs")),"-o",str(binary)],check=True)
        subprocess.run([str(binary)],check=True)
