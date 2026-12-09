# Builds locations.json (and scatter.json, a point cloud of every script coordinate that shows the
# shape of the land) for Altify M.A.P and worldsmith `tpnear`, from scripts you decompiled yourself.
# Code only: this repository holds no game data. Every game-specific name (script names, native
# names, category patterns, standard places) comes from your own rules file (see rules.example.json).
#
# usage: python map_locations.py --scripts <dir of *.cs> --natives <rvamap.tsv> --names <allscn.tsv>
#            --rules <rules.json> --out <dir> [--worldsmith <repo>] [--landmarks <landmarks.txt>]
#            [--eventspots <eventspots.txt>] [--events-table <EVENTS-ALL.md>]
#
# Inputs (all yours, none shipped here):
#   scripts      decompiled scripts, one <0xHASH...>.cs per script (file name starts with 0x + 8 hex)
#   natives      tab-separated: rva, ?, namespace, name[, ?, alias]; maps rva_XXXXXXXX calls to names
#   names        tab-separated: script hash (hex), script name
#   rules        JSON, see rules.example.json
#   worldsmith   a worldsmith checkout: event / robbery program names and Landmarks teleports
#   landmarks    lines "Name = x, y, z"
#   eventspots   lines "<program> x y z [x y z ...] # Name"
#   events-table markdown rows "| 0xHASH | ... | D |" (D discoverable, CI ambient character)
import argparse, collections, json, os, re

ap = argparse.ArgumentParser()
for a in ("scripts", "natives", "names", "rules", "out"):
    ap.add_argument("--" + a, required=True)
for a in ("worldsmith", "landmarks", "eventspots", "events-table"):
    ap.add_argument("--" + a)
A = ap.parse_args()
R = json.load(open(A.rules, encoding="utf-8"))

def j(s):
    h = 0
    for c in s.lower().encode():
        h = (h + c) & 0xffffffff; h = (h + (h << 10)) & 0xffffffff; h ^= h >> 6
    h = (h + (h << 3)) & 0xffffffff; h ^= h >> 11; return (h + (h << 15)) & 0xffffffff

def read(p):
    return open(p, encoding="utf-8", errors="replace").read() if p and os.path.exists(p) else ""

ev_kind = {int(h, 16): k for h, k in re.findall(r'^\| 0x([0-9A-Fa-f]{8}) \| [^|]* \| (D|CI) \|', read(A.events_table), re.M)}
HIDDEN_CATS = {"D": "discoverables", "CI": "ambient characters"}

nat = {}
for l in read(A.natives).splitlines():
    p = l.split("\t")
    if len(p) >= 4:
        name = p[5] if len(p) > 5 and p[5] and p[3].startswith("_0x") else (p[2] + "::" + p[3])
        nat[p[0].lower()] = name.split("::")[-1]
names = {}
for l in read(A.names).splitlines():
    p = l.split("\t")
    if len(p) > 1 and p[1]:
        names[int(p[0], 16)] = p[1].strip()

ws = A.worldsmith
events_rs = read(os.path.join(ws, "core", "src", "events.rs")) if ws else ""
robbery_rs = read(os.path.join(ws, "core", "src", "robbery.rs")) if ws else ""
for p in re.findall(r'\("[^"]+", "([a-z0-9]+)"\)', events_rs + robbery_rs):
    names.setdefault(j(p), p)
event_names = dict((p, n) for n, p in re.findall(r'\("([^"]+)", "([a-z0-9]+)"\)', events_rs))
rob_names = dict((p, n) for n, p in re.findall(r'\("([^"]+)", "([a-z0-9]+)"\)', robbery_rs))

V = re.compile(r'new Vector3\((-?[0-9.]+)f, (-?[0-9.]+)f, (-?[0-9.]+)f\)')
CALL = re.compile(r'(rva_[0-9A-Fa-f]{8})\([^()]*(?:\([^()]*\)[^()]*)*$')
CALLED = re.compile(r'(rva_[0-9A-Fa-f]{8})\(')
# rules: native name -> [label, confidence]; names of natives that add a map blip / read stats
KIND = {k: tuple(v) for k, v in R.get("kinds", {}).items()}
BLIP = R.get("blip_native_contains", [])
GATE = R.get("gate_native_contains", [])
SECRET = re.compile(R["secret_string_pattern"]) if R.get("secret_string_pattern") else None
SKIP = set(R.get("skip_scripts", []))
CATS = [(re.compile(p), c) for p, c in R.get("categories", [])]
PREFIX = R.get("prefix_categories", {})

def nice(n):
    return re.sub(r'(intro|aftermath)$', r' \1', n)

def category(n):
    if n in SKIP: return None
    if n in rob_names: return "robberies"
    for rx, c in CATS:
        if c != "events" and rx.search(n): return c
    if n in event_names: return "events"
    for pre, c in PREFIX.items():
        if n.startswith(pre): return c
    return R.get("default_category", "missions")

entries, scatter = [], set()
def add(cat, name, p, conf, notes="", src="", hidden=False):
    e = {"cat": cat, "name": name, "x": round(p[0], 2), "y": round(p[1], 2), "z": round(p[2], 2), "conf": conf, "notes": notes, "src": src}
    if hidden: e["hidden"] = True
    entries.append(e)

def natives_of(text):
    return {nat.get("0x" + r[4:].lower(), "") for r in set(CALLED.findall(text))}

for fn in sorted(os.listdir(A.scripts)):
    if not fn.endswith(".cs"): continue
    h = int(fn[2:10], 16)
    n = names.get(h)
    pts = []
    text = read(os.path.join(A.scripts, fn))
    used = natives_of(text)
    blip = any(b in u for u in used for b in BLIP)
    gated = any(g in u for u in used for g in GATE)
    secret = bool(SECRET and SECRET.search(text))
    for line in text.splitlines():
        for m in V.finditer(line):
            x, y, z = map(float, m.groups())
            if not (abs(x) > 200 or abs(y) > 200) or abs(x) > 20000 or abs(y) > 20000 or not -200 < z < 3000: continue
            scatter.add((round(x / 8) * 8, round(y / 8) * 8))
            c = CALL.search(line[:m.start()])
            kind = KIND.get(nat.get("0x" + c.group(1)[4:].lower(), "")) if c else None
            pts.append((x, y, z, kind))
    if not pts: continue
    cat = category(n) if n else "unidentified"
    if cat is None: continue
    label = (event_names.get(n) or rob_names.get(n) or nice(n)) if n else "script 0x%08X" % h
    src = "%s 0x%08X" % (n or "?", h)
    why = "no game blip" if not blip else "reads unlock stats" if gated else ""
    hk = ev_kind.get(h) or ("D" if secret and cat in ("missions", "events") else None)
    if hk:
        cat = HIDDEN_CATS[hk]
    elif cat == "missions" and not blip:
        cat = "locked missions"
    elif cat == "collectibles" and not blip:
        cat = "hidden collectibles"
    kept = []
    for x, y, z, kind in pts:
        if all(abs(x - a) + abs(y - b) > 25 for a, b, *_ in kept): kept.append((x, y, z, kind))
    # the program's own spot: first high-signal coordinate, else the densest cluster's first point
    cnt = collections.Counter((round(x / 150), round(y / 150)) for x, y, *_ in pts)
    cell = cnt.most_common(1)[0][0]
    main = next((p for p in kept if p[3]), None) or next(p for p in kept if (round(p[0] / 150), round(p[1] / 150)) == cell)
    if cat in ("missions", "locked missions"):
        locked = cat == "locked missions"
        add(cat, label, main, "medium" if n else "low", "mission start (densest script spot)" + (", must be found: " + why if locked else ""), src, locked)
        for x, y, z, kind in kept[:40]:
            if (x, y, z, kind) == main: continue
            if kind and kind[0] == "objective / locate" and not blip:
                add("secret objectives", "%s: objective" % label, (x, y, z), kind[1], "locate check, no game blip", src, True)
                continue
            add("mission-spots", "%s: %s" % (label, kind[0] if kind else "spot"), (x, y, z), kind[1] if kind else "low", "in-mission location", src)
    elif cat in ("collectibles", "hidden collectibles"):
        for i, (x, y, z, kind) in enumerate(kept[:120]):
            add(cat, "%s #%d" % (label, i + 1), (x, y, z), kind[1] if kind else "low", kind[0] if kind else "script spot", src, cat != "collectibles")
    elif cat in ("discoverables", "ambient characters"):
        add(cat, label, main, "medium" if n else "low", ("discoverable or secret" if cat == "discoverables" else "ambient character"), src, True)
        for x, y, z, kind in kept[1:6]:
            if kind: add(cat, "%s: %s" % (label, kind[0]), (x, y, z), kind[1], "", src, True)
    else:
        add(cat, label, main, "medium" if n else "low", main[3][0] if main[3] else "script spot", src)
        if cat == "unidentified": continue
        for x, y, z, kind in kept[1:6]:
            if kind: add(cat, "%s: %s" % (label, kind[0]), (x, y, z), kind[1], "", src)

# worldsmith events / robberies: extra spots per program
for l in read(A.eventspots).splitlines():
    if l.startswith("#") or not l.strip(): continue
    body, _, nm = l.partition("#")
    w = body.split(); p = w[0]; f = list(map(float, w[1:]))
    rob = p in rob_names
    cat = "robberies" if rob else "event triggers"
    for i in range(0, len(f) - 2, 3):
        add(cat, "%s (spot %d)" % (nm.strip(), i // 3 + 1), f[i:i + 3], "medium", "random event trigger point" if not rob else "eventspots", p, not rob)

# landmarks: worldsmith Teleport > Landmarks defaults + your landmarks.txt
lm = {}
tp = read(os.path.join(ws, "core", "src", "teleports.rs")) if ws else ""
if tp:
    places = re.findall(r'^\s+"([^"]+)",$', tp.split("pub const BASE")[0], re.M)
    for i, x, y, z in re.findall(r'a\[(\d+)\] = Some\(\[(-?[0-9.]+), (-?[0-9.]+), (-?[0-9.]+)\]\)', tp):
        if int(i) < len(places):
            lm[places[int(i)]] = (float(x), float(y), float(z))
for l in read(A.landmarks).splitlines():
    if "=" in l and not l.startswith("#"):
        k, v = l.split("=", 1); lm[k.strip()] = tuple(map(float, v.split(",")))
for k, p in lm.items():
    add("landmarks", k, p, "medium", "worldsmith Teleport > Landmarks", "teleports.rs / landmarks.txt")

# standard places (rules: from a landmark, or the first entry of a script)
std = []
for s in R.get("standard", []):
    if "landmark" in s and s["landmark"] in lm:
        std.append((s["name"], lm[s["landmark"]], "medium", s.get("why", "landmark")))
    elif "script" in s:
        e = next((e for e in entries if e["src"].split(" ")[0] == s["script"]), None)
        if e: std.append((s["name"], (e["x"], e["y"], e["z"]), "low", "from " + s["script"]))
real = [e for e in entries if e["cat"] != "unidentified"]
if real:
    hi = max(real, key=lambda e: e["z"])
    std.append(("Highest scripted point", (hi["x"], hi["y"], hi["z"]), "medium", "max z of all script spots: " + hi["name"]))
for nm, p, c, why in std:
    add("standard", nm, p, c, why, "derived")

os.makedirs(A.out, exist_ok=True)
cats = collections.Counter(e["cat"] for e in entries)
json.dump({"version": 2, "hidden_categories": sorted({e["cat"] for e in entries if e.get("hidden")}), "note": "Built by map_locations.py from your decompiled scripts; not visited in game unless noted.",
           "categories": dict(cats), "locations": entries}, open(os.path.join(A.out, "locations.json"), "w", encoding="utf-8"), indent=0)
json.dump(sorted(scatter), open(os.path.join(A.out, "scatter.json"), "w"), separators=(",", ":"))
print(len(entries), "locations", dict(cats), len(scatter), "scatter cells ->", A.out)
