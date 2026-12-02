#!/usr/bin/env python3
"""Assembles the Calagopus extension archive (.c7s.zip).

The archive layout is Metadata.toml, backend/, frontend/, migrations/. The
crates shared with gatectl (gate-routing-core, gate-client, cloudflare-dns,
gate-sync) are vendored into backend/vendor/ with their workspace-inherited
fields written out, because the extension is compiled inside the panel's
Cargo workspace.

    scripts/package-extension.py            -> dist/<identifier>.c7s.zip
    scripts/package-extension.py --dir DIR  -> also leave the unpacked tree in DIR
"""
import argparse, shutil, sys, tomllib, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXT = ROOT / "extension"
VENDORED = {  # package name -> crate dir
    "gate-routing-core": "core",
    "gate-client": "gate-client",
    "cloudflare-dns": "cloudflare",
    "gate-sync": "sync",
}


def toml_value(v):
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, str):
        return '"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"'
    if isinstance(v, list):
        return "[" + ", ".join(toml_value(x) for x in v) + "]"
    if isinstance(v, dict):
        return "{ " + ", ".join(f"{k} = {toml_value(x)}" for k, x in v.items()) + " }"
    return str(v)


def vendor_manifest(crate_dir: Path, ws: dict) -> str:
    m = tomllib.loads((crate_dir / "Cargo.toml").read_text())
    pkg = dict(m["package"])
    for k, v in list(pkg.items()):
        if isinstance(v, dict) and v.get("workspace"):
            pkg[k] = ws["workspace"]["package"][k]
    lines = ["# Vendored from the gate-calagopus-integration workspace; do not edit here.", "[package]"]
    lines += [f"{k} = {toml_value(v)}" for k, v in pkg.items()]
    lines += ["", "[dependencies]"]
    for name, spec in m.get("dependencies", {}).items():
        if isinstance(spec, dict) and spec.get("workspace"):
            if name in VENDORED:
                spec = {"path": f"../{name}"}
            else:
                base = ws["workspace"]["dependencies"][name]
                extra = spec.get("features", [])
                spec = {"version": base} if isinstance(base, str) else dict(base)
                if extra:
                    spec["features"] = sorted(set(spec.get("features", [])) | set(extra))
        lines.append(f"{name} = {toml_value(spec)}")
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", help="unpacked output directory")
    args = ap.parse_args()

    meta = tomllib.loads((EXT / "Metadata.toml").read_text())
    ident = meta["package_name"].replace(".", "_")
    ws = tomllib.loads((ROOT / "Cargo.toml").read_text())

    out = Path(args.dir) if args.dir else ROOT / "dist" / "build" / ident
    if out.exists():
        shutil.rmtree(out)
    shutil.copytree(EXT, out, ignore=shutil.ignore_patterns("node_modules", "target", "vendor"))
    for name, d in VENDORED.items():
        src = ROOT / "crates" / d
        dst = out / "backend" / "vendor" / name
        shutil.copytree(src / "src", dst / "src")
        (dst / "Cargo.toml").write_text(vendor_manifest(src, ws))

    zpath = ROOT / "dist" / f"{ident}.c7s.zip"
    zpath.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(zpath, "w", zipfile.ZIP_DEFLATED) as z:
        for p in sorted(out.rglob("*")):
            rel = p.relative_to(out).as_posix()
            if p.is_dir():
                z.writestr(rel + "/", "")  # the panel checks for directory entries
            else:
                z.write(p, rel)
    print(zpath)


if __name__ == "__main__":
    sys.exit(main())
