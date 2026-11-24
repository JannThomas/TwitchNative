#!/usr/bin/env python3
"""Packs a webOS .ipk without LG's tools: an `ar` archive of debian-binary,
control.tar.gz and data.tar.gz. Member names are written bare — GNU ar's
trailing slash makes the TV's installer reject the package."""
import gzip, io, json, os, sys, tarfile

def tar_gz(entries):
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", compresslevel=9, mtime=0) as zipped:
        with tarfile.open(fileobj=zipped, mode="w", format=tarfile.GNU_FORMAT) as tar:
            seen = set()
            for name, data, mode in entries:
                parts = name.split("/")[:-1]
                for depth in range(1, len(parts) + 1):
                    folder = "/".join(parts[:depth])
                    if folder not in seen:
                        seen.add(folder)
                        info = tarfile.TarInfo(folder)
                        info.type, info.mode, info.uname, info.gname = tarfile.DIRTYPE, 0o755, "root", "root"
                        tar.addfile(info)
                info = tarfile.TarInfo(name)
                info.size, info.mode, info.uname, info.gname = len(data), mode, "root", "root"
                tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()

def main(stage, out):
    appinfo = json.load(open(os.path.join(stage, "appinfo.json")))
    app, version = appinfo["id"], appinfo["version"]
    entries, size = [], 0
    for root, _, files in sorted(os.walk(stage)):
        for name in sorted(files):
            path = os.path.join(root, name)
            data = open(path, "rb").read()
            size += len(data)
            relative = os.path.relpath(path, stage)
            mode = 0o755 if relative == appinfo["main"] else 0o644
            entries.append((f"usr/palm/applications/{app}/{relative}", data, mode))
    package = {"app": app, "id": app, "loc_name": appinfo["title"], "package_format_version": 2,
               "vendor": appinfo.get("vendor", ""), "version": version}
    entries.append((f"usr/palm/packages/{app}/packageinfo.json", json.dumps(package, indent=4).encode(), 0o644))
    control = (f"Package: {app}\nVersion: {version}\nSection: misc\nPriority: optional\nArchitecture: arm\n"
               f"Installed-Size: {size // 1024}\nMaintainer: {appinfo.get('vendor', 'unknown')}\n"
               f"Description: {appinfo['title']}\nwebOS-Package-Format-Version: 2\nwebOS-Packager-Version: twitchnative-mkipk/1\n")
    members = [("debian-binary", b"2.0\n"), ("control.tar.gz", tar_gz([("control", control.encode(), 0o644)])),
               ("data.tar.gz", tar_gz(entries))]
    with open(out, "wb") as ipk:
        ipk.write(b"!<arch>\n")
        for name, data in members:
            ipk.write(f"{name:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(data):<10}`\n".encode())
            ipk.write(data)
            if len(data) % 2:
                ipk.write(b"\n")
    print(out, os.path.getsize(out))

if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
