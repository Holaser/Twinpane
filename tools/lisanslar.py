"""Exe'nin içindeki paketlerin lisans metinlerini UCUNCU-TARAF-LISANSLARI.txt'ye toplar."""
import json, pathlib, subprocess

root = pathlib.Path(__file__).parent.parent
target = "x86_64-pc-windows-msvc"
run = lambda *a: subprocess.run(["cargo", *a], cwd=root, capture_output=True, encoding="utf8", check=True).stdout
meta = json.loads(run("metadata", "--locked", "--format-version", "1", "--filter-platform", target))
tree = run("tree", "--locked", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "-f", "{p}")
used = {tuple(l.split()[:2]) for l in tree.splitlines() if l.strip()}
texts, names, without = {}, [], []
for p in sorted(meta["packages"], key=lambda p: p["name"]):
    if p["source"] is None or (p["name"], "v" + p["version"]) not in used:
        continue
    names.append(f"{p['name']} {p['version']}: {p['license']}")
    folder = pathlib.Path(p["manifest_path"]).parent
    found = [f for f in folder.rglob("*") if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "OFL", "UFL", "UNLICENSE")) and f.suffix != ".rs"]
    if not found:
        assert "Apache-2.0" in p["license"], names[-1]
        without.append(p["name"])
    for f in sorted(found):
        text = "\n".join(l.rstrip() for l in f.read_text("utf8", "replace").strip().splitlines())
        texts.setdefault(text, []).append(f"{p['name']} {p['version']}")
texts.setdefault("\n".join(l.rstrip() for l in (root / "res/font/OFL.txt").read_text("utf8").strip().splitlines()), []).append("DM Sans")
line = "\n" + "=" * 80 + "\n"
out = "Twinpane şu açık kaynak paketleri ve yazı tiplerini içerir:\n\n" + "\n".join(names) + "\nDM Sans: OFL-1.1\n\n"
out += "Kendi lisans dosyası olmayan paketler Apache-2.0 ile kullanılır (metni aşağıda): " + ", ".join(without) + "\n"
for text, who in texts.items():
    out += line + ", ".join(dict.fromkeys(who)) + line + "\n" + text + "\n"
(root / "UCUNCU-TARAF-LISANSLARI.txt").write_text(out, "utf8", newline="\n")
print(len(names), "paket,", len(texts), "metin")
