"""Generates a throwaway test pack (manifest.json + one jar) for trying the updater locally.

    python scripts/make_pack.py <out-dir> <port> <version> [jar-size-bytes]

The jar content is deterministic per version, so re-running with the same arguments is
idempotent. The manifest points at http://127.0.0.1:<port>/ and removes older
classes-tree jars, mirroring the real Claude SMP manifest shape (schema 1).
"""
import hashlib
import json
import random
import sys
from pathlib import Path


def main() -> None:
    out = Path(sys.argv[1])
    port = int(sys.argv[2])
    version = sys.argv[3]
    size = int(sys.argv[4]) if len(sys.argv) > 4 else 152938
    out.mkdir(parents=True, exist_ok=True)

    jar_name = f"classes-tree-{version}.jar"
    data = random.Random(version).randbytes(size)
    (out / jar_name).write_bytes(data)
    manifest = {
        "schema": 1,
        "name": "Claude SMP",
        "version": version,
        "files": [
            {
                "path": f"mods/{jar_name}",
                "url": f"http://127.0.0.1:{port}/{jar_name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        ],
        "remove": ["mods/classes-tree-*.jar"],
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print(f"wrote {jar_name} and manifest.json for version {version}")


if __name__ == "__main__":
    main()
