# Builds locations.json (and scatter.json, a point cloud of every script coordinate that shows the
# shape of the land) for Altify M.A.P and worldsmith `tpnear`, from your own game: scripts you
# decompiled yourself, the trainer's source and the files the trainer writes beside its log.
# Code only: this repository holds no game data. Every game-specific name (script names, native
# names, category patterns, standard places) comes from your own rules file (see rules.example.json).
#
# Build from decompiled scripts:
#   python map_locations.py --out <dir> --scripts <dir of *.cs> --natives <rvamap.tsv>
#       --names <allscn.tsv> --rules <rules.json> [sources...]
# Refresh an existing locations.json (no scripts needed): clean it up and add the sources below:
#   python map_locations.py --out <dir> --from <locations.json> [sources...]
# Check a file: prints a report, exits 1 when it has errors:
#   python map_locations.py --check <locations.json> [--bounds ... | --base-bin ...]
#
# Sources (all yours, none shipped here):
#   --worldsmith   a worldsmith checkout (repeatable): event programs (randevents.rs or events.rs),
#                  the event table (eventmap.rs / eventmap_table.rs), robbery.rs, scenespot.rs,
#                  maps.rs, teleports.rs. A later checkout fills in files an earlier one lacks.
#   --landmarks    landmarks.txt beside the trainer's log: lines "Name = x, y, z"
#   --eventspots   eventspots.txt: lines "<program> x y z [x y z ...] # Name"
#   --eventlog     worldsmith.log: the "events: def ... at x,y,z ... ids [...]" lines that
#                  `event defs <name>` and `event defs near` write
#   --eventdefs    a tab separated dump: "<0xhash or program>\tx\ty\tz" per line
#   --events-table EVENTS-ALL.md rows "| 0xHASH | ... | D |" (D discoverable, CI ambient character)
#   --rules        rules.json; its "interiors" list adds interiors with their floor and entry point
#   --bounds       minx,miny,maxx,maxy of the playable land; else --base-bin (altmap-base.bin's box)
#
# Every entry gets a stable "id", a normalised category and name, "hidden": true when the game's
# own map does not show it (an Altify marker), "cmd" when the trainer has a chat command for it,
# and for interiors "interior": true, "floor" (z of the floor) and "entry" (a point outside).
import argparse, collections, hashlib, json, math, os, re, struct, sys

# Altify markers: categories of things the game's own map does not show.
HIDDEN_CATS = {
    "discoverables", "ambient characters", "locked missions", "hidden collectibles", "event triggers",
    "secret objectives", "events", "event starts", "street racer meets", "robbery spots", "scene spots",
    "landmarks", "interiors", "minigame maps",
}
EVENT_CATS = {"events", "event starts", "event triggers", "street racer meets", "discoverables", "ambient characters"}
CONF_RANK = {"high": 3, "medium": 2, "low": 1}
# without --bounds or --base-bin: only the generator's own sanity box
SANE_BOUNDS = (-20000.0, -20000.0, 20000.0, 20000.0)
Z_RANGE = (-500.0, 3000.0)
Z_DEEP = -50.0
HIDDEN_KIND = {"D": "discoverables", "CI": "ambient characters"}


def joaat(s):
    h = 0
    for c in s.lower().encode():
        h = (h + c) & 0xffffffff
        h = (h + (h << 10)) & 0xffffffff
        h ^= h >> 6
    h = (h + (h << 3)) & 0xffffffff
    h ^= h >> 11
    return (h + (h << 15)) & 0xffffffff


def read(p):
    return open(p, encoding="utf-8", errors="replace").read() if p and os.path.exists(p) else ""


def program_hash(p):
    return int(p[2:], 16) if p.lower().startswith("0x") else joaat(p)


# ---------------------------------------------------------------------------------------------
# names

def norm_cat(c):
    c = re.sub(r"[\s_\-]+", " ", str(c or "")).strip().lower()
    return c


def norm_name(n):
    n = re.sub(r"\s+", " ", str(n or "").replace("_", " ")).strip()
    if n.startswith("script 0x"):
        n = "Unnamed script" + n[6:]
    if n and n[0].isalpha() and n[0].islower():
        n = n[0].upper() + n[1:]
    return n


def natural(s):
    """Sort key: "start 2" before "start 10"."""
    return [int(p) if p.isdigit() else p for p in re.split(r"(\d+)", s.lower())]


def program_of(src):
    """The program name a "src" field starts with ("carbomb 0xA175FE13" -> carbomb)."""
    p = (src or "").split(" ")[0]
    return p if re.fullmatch(r"[a-z0-9_]+|0x[0-9A-Fa-f]{8}", p) and p not in ("derived", "?") else ""


def quote(a):
    return '"%s"' % a if " " in a else a


# ---------------------------------------------------------------------------------------------
# the trainer's source (pure: text in, rows out)

def parse_events(text):
    """(label, program) of the trainer's event list (`pub const EVENTS` in randevents.rs or events.rs)."""
    m = re.search(r"pub const EVENTS[^=]*=\s*\[(.*?)\n\];", text, re.S)
    body = m.group(1) if m else ""
    return re.findall(r'\("([^"]+)", "([A-Za-z0-9_]+)"\)', body)


def parse_robberies(text):
    m = re.search(r"pub const TARGETS[^=]*=\s*\[(.*?)\n\];", text, re.S)
    return re.findall(r'\("([^"]+)", "([a-z0-9_]+)"\)', m.group(1) if m else "")


def parse_links(text):
    """The event table: event name hash -> program (eventmap.rs LINKS rows)."""
    out = {}
    for prog, names, hashes in re.findall(r'\("([^"]+)", &\[([^\]]*)\], &\[([^\]]*)\]\)', text):
        for nm in re.findall(r'"([^"]+)"', names):
            out[joaat(nm)] = prog
        for hx in re.findall(r"0x([0-9a-fA-F_]+)", hashes):
            out[int(hx.replace("_", ""), 16)] = prog
    return out


def parse_scenespots(text):
    """scenespot.rs TABLE rows: dicts name, label, at, interior, needs, conf."""
    m = re.search(r'const TABLE: &str = "(.*?)";', text, re.S)
    rows = []
    for line in (m.group(1) if m else "").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        c = [x.strip() for x in line.split("|")]
        if len(c) != 10:
            continue
        try:
            at = [float(c[2]), float(c[3]), float(c[4])]
        except ValueError:
            continue
        rows.append({"name": c[0], "label": c[1], "at": at, "interior": c[6], "needs": c[7], "conf": c[8]})
    return rows


def parse_minigame_maps(text):
    """maps.rs MAPS: (name, [x, y, z]) of the minigame maps (separate map parts)."""
    return [(n, [float(x), float(y), float(z)]) for n, x, y, z in re.findall(r'Map \{ name: "([^"]+)", parts: \[[^\]]*\], at: \[(-?[0-9.]+), (-?[0-9.]+), (-?[0-9.]+)\] \}', text)]


def parse_teleport_landmarks(text):
    if not text:
        return {}
    places = re.findall(r'^\s+"([^"]+)",$', text.split("pub const BASE")[0], re.M)
    out = {}
    for i, x, y, z in re.findall(r"a\[(\d+)\] = Some\(\[(-?[0-9.]+), (-?[0-9.]+), (-?[0-9.]+)\]\)", text):
        if int(i) < len(places):
            out[places[int(i)]] = (float(x), float(y), float(z))
    return out


def parse_landmarks_txt(text):
    out = {}
    for l in text.splitlines():
        if "=" in l and not l.lstrip().startswith("#"):
            k, v = l.split("=", 1)
            try:
                p = tuple(float(x) for x in v.split(","))
            except ValueError:
                continue
            if len(p) == 3 and k.strip():
                out[k.strip()] = p
    return out


def parse_eventspots(text):
    """(program, name, [points]) per line of eventspots.txt."""
    out = []
    for l in text.splitlines():
        if l.startswith("#") or not l.strip():
            continue
        body, _, nm = l.partition("#")
        w = body.split()
        if not w:
            continue
        try:
            f = [float(x) for x in w[1:]]
        except ValueError:
            continue
        out.append((w[0], nm.strip() or w[0], [f[i:i + 3] for i in range(0, len(f) - 2, 3)]))
    return out


DEF_LINE = re.compile(r"events: def name 0x([0-9a-fA-F]+) kind 0x([0-9a-fA-F]+) .*? at (-?[0-9.]+),(-?[0-9.]+),(-?[0-9.]+)(?: .*?ids \[([^\]]*)\])?")


def parse_eventlog(text):
    """(hashes, (x, y, z)) of each event definition line in worldsmith.log: the definition's name,
    kind and launched ids, any of which may be an event program or an event table name."""
    out = []
    for l in text.splitlines():
        m = DEF_LINE.search(l)
        if not m:
            continue
        hs = [int(m.group(1), 16), int(m.group(2), 16)] + [int(x, 16) for x in re.findall(r"0x([0-9a-fA-F]+)", m.group(6) or "")]
        out.append((hs, tuple(float(v) for v in m.group(3, 4, 5))))
    return out


def parse_eventdefs(text):
    out = []
    for l in text.splitlines():
        p = l.split("\t") if "\t" in l else l.split()
        if len(p) < 4 or l.startswith("#"):
            continue
        try:
            out.append(([program_hash(p[0])], (float(p[1]), float(p[2]), float(p[3]))))
        except ValueError:
            continue
    return out


class Trainer:
    """What the trainer's source says: event programs, robberies, the event table and the rest."""

    def __init__(self, checkouts=()):
        self.events, self.robberies, self.links = [], [], {}
        self.scenespots, self.minigames, self.landmarks = [], [], {}
        src = lambda name: next((t for t in (read(os.path.join(c, "core", "src", name)) for c in checkouts) if t), "")
        ev = next((e for e in (parse_events(src(n)) for n in ("randevents.rs", "events.rs")) if e), [])
        self.events = ev
        self.robberies = parse_robberies(src("robbery.rs"))
        for c in checkouts:
            for n in ("eventmap.rs", "eventmap_table.rs"):
                self.links.update(parse_links(read(os.path.join(c, "core", "src", n))))
        self.scenespots = parse_scenespots(src("scenespot.rs"))
        self.minigames = parse_minigame_maps(src("maps.rs"))
        self.landmarks = parse_teleport_landmarks(src("teleports.rs"))
        self.label = {p: l for l, p in self.events}
        self.rob_label = {p: l for l, p in self.robberies}
        self.by_hash = {program_hash(p): p for _, p in self.events + self.robberies}

    def program(self, h):
        return self.by_hash.get(h) or self.links.get(h)


# ---------------------------------------------------------------------------------------------
# entries

def entry(cat, name, p, conf="medium", notes="", src="", hidden=False, **extra):
    e = {"cat": cat, "name": name, "x": round(float(p[0]), 2), "y": round(float(p[1]), 2), "z": round(float(p[2]), 2), "conf": conf, "notes": notes, "src": src}
    if hidden:
        e["hidden"] = True
    e.update({k: v for k, v in extra.items() if v is not None})
    return e


def recategorise(e, tr=None):
    """Old builds put the meet spots and robbery spots in the shared trigger / robbery layers."""
    prog = program_of(e.get("src", ""))
    cat = e["cat"]
    if cat == "event triggers" and prog == "streetracermeet":
        return "street racer meets"
    if cat == "robberies" and (e.get("notes") == "eventspots" or e.get("src") in (tr.rob_label if tr else ())):
        return "robbery spots"
    return cat


def command_for(e, tr=None):
    """The trainer's chat command for an entry, when it has one."""
    cat, prog = e["cat"], program_of(e.get("src", "")) or e.get("src", "")
    if cat in ("robbery spots", "robberies") and prog and (not tr or prog in tr.rob_label):
        return "/rob start %s" % prog
    if cat in EVENT_CATS and prog and re.fullmatch(r"[a-z0-9_]+|0x[0-9A-Fa-f]{8}", prog) and (not tr or not tr.events or prog in tr.label or prog.startswith("0x")):
        return "/event start %s" % prog
    if cat == "landmarks":
        return "/tp %s" % quote(e["name"])
    return None


def sources(A, tr, rules):
    """Altify marker entries from the trainer and its files."""
    out = []
    # event start points read from the game's event definitions (the trainer's dumps)
    defs = parse_eventlog(read(A.eventlog)) + parse_eventdefs(read(A.eventdefs))
    seen = collections.defaultdict(list)
    for hs, p in defs:
        prog = next((tr.program(h) for h in hs if tr.program(h)), None)
        if prog and all(math.dist(p, q) > 2.0 for q in seen[prog]):
            seen[prog].append(p)
    for prog, pts in sorted(seen.items()):
        label = tr.label.get(prog) or tr.rob_label.get(prog) or prog
        rob = prog in tr.rob_label
        for i, p in enumerate(pts):
            out.append(entry("robbery spots" if rob else "event starts", "%s: start %d" % (label, i + 1), p, "medium", "start point of the game's own event definition", "%s 0x%08X" % (prog, program_hash(prog)), True))
    # eventspots.txt: the meet spots, robbery spots and other event trigger points
    for prog, nm, pts in parse_eventspots(read(A.eventspots)):
        cat = "street racer meets" if prog == "streetracermeet" else "robbery spots" if prog in tr.rob_label else "event triggers"
        for i, p in enumerate(pts):
            out.append(entry(cat, "%s (spot %d)" % (nm, i + 1), p, "medium", "eventspots", prog, True))
    # scene spots, and the interiors they stand in
    rooms = {}
    for r in tr.scenespots:
        inside = bool(r["interior"])
        out.append(entry("scene spots", r["label"], r["at"], r["conf"] if r["conf"] in CONF_RANK else "low", r["needs"], "scenespot.rs " + r["name"], True, cmd="/scenespot " + r["name"], interior=inside or None, floor=r["at"][2] if inside else None))
        if inside:
            rooms.setdefault(r["interior"], r["at"])
    entries = {n: None for n in rooms}
    for it in rules.get("interiors", []):
        if "at" in it and it.get("name"):
            rooms[it["name"]] = it["at"]
            entries[it["name"]] = it.get("entry")
    for n, at in rooms.items():
        out.append(entry("interiors", n, at, "medium", "interior: floor at z %.2f" % at[2], "scenespot.rs / rules.json", True, interior=True, floor=round(at[2], 2), entry=[round(v, 2) for v in entries[n]] if entries.get(n) else None))
    # minigame maps: separate map parts, loaded from the trainer's menu before going there
    for n, at in tr.minigames:
        out.append(entry("minigame maps", n, at, "high", "its map parts load first: menu World > Maps > Minigame maps > Go to %s" % n, "maps.rs", True, interior=True, floor=at[2], tp=False))
    # landmarks: the trainer's Teleport > Landmarks defaults and your landmarks.txt
    lm = dict(tr.landmarks)
    lm.update(parse_landmarks_txt(read(A.landmarks)))
    for k, p in lm.items():
        out.append(entry("landmarks", k, p, "medium", "worldsmith Teleport > Landmarks", "teleports.rs / landmarks.txt", True))
    return out, lm


# ---------------------------------------------------------------------------------------------
# the decompiled scripts

def scan_scripts(A, R, tr):
    ev_kind = {int(h, 16): k for h, k in re.findall(r"^\| 0x([0-9A-Fa-f]{8}) \| [^|]* \| (D|CI) \|", read(A.events_table), re.M)}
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
    for _, p in tr.events + tr.robberies:
        if not p.startswith("0x"):
            names.setdefault(joaat(p), p)
    event_names, rob_names = tr.label, tr.rob_label
    V = re.compile(r"new Vector3\((-?[0-9.]+)f, (-?[0-9.]+)f, (-?[0-9.]+)f\)")
    CALL = re.compile(r"(rva_[0-9A-Fa-f]{8})\([^()]*(?:\([^()]*\)[^()]*)*$")
    CALLED = re.compile(r"(rva_[0-9A-Fa-f]{8})\(")
    KIND = {k: tuple(v) for k, v in R.get("kinds", {}).items()}
    BLIP, GATE = R.get("blip_native_contains", []), R.get("gate_native_contains", [])
    SECRET = re.compile(R["secret_string_pattern"]) if R.get("secret_string_pattern") else None
    SKIP = set(R.get("skip_scripts", []))
    CATS = [(re.compile(p), c) for p, c in R.get("categories", [])]
    PREFIX = R.get("prefix_categories", {})

    def nice(n):
        return re.sub(r"(intro|aftermath)$", r" \1", n)

    def category(n):
        if n in SKIP:
            return None
        if n in rob_names:
            return "robberies"
        for rx, c in CATS:
            if c != "events" and rx.search(n):
                return c
        if n in event_names:
            return "events"
        for pre, c in PREFIX.items():
            if n.startswith(pre):
                return c
        return R.get("default_category", "missions")

    out, scatter = [], set()
    add = lambda *a: out.append(entry(*a))
    for fn in sorted(os.listdir(A.scripts)):
        if not fn.endswith(".cs"):
            continue
        h = int(fn[2:10], 16)
        n = names.get(h)
        pts = []
        text = read(os.path.join(A.scripts, fn))
        used = {nat.get("0x" + r[4:].lower(), "") for r in set(CALLED.findall(text))}
        blip = any(b in u for u in used for b in BLIP)
        gated = any(g in u for u in used for g in GATE)
        secret = bool(SECRET and SECRET.search(text))
        for line in text.splitlines():
            for m in V.finditer(line):
                x, y, z = map(float, m.groups())
                if not (abs(x) > 200 or abs(y) > 200) or abs(x) > 20000 or abs(y) > 20000 or not -200 < z < 3000:
                    continue
                scatter.add((round(x / 8) * 8, round(y / 8) * 8))
                c = CALL.search(line[:m.start()])
                kind = KIND.get(nat.get("0x" + c.group(1)[4:].lower(), "")) if c else None
                pts.append((x, y, z, kind))
        if not pts:
            continue
        cat = category(n) if n else "unidentified"
        if cat is None:
            continue
        label = (event_names.get(n) or rob_names.get(n) or nice(n)) if n else "script 0x%08X" % h
        src = "%s 0x%08X" % (n or "?", h)
        why = "no game blip" if not blip else "reads unlock stats" if gated else ""
        hk = ev_kind.get(h) or ("D" if secret and cat in ("missions", "events") else None)
        if hk:
            cat = HIDDEN_KIND[hk]
        elif cat == "missions" and not blip:
            cat = "locked missions"
        elif cat == "collectibles" and not blip:
            cat = "hidden collectibles"
        kept = []
        for x, y, z, kind in pts:
            if all(abs(x - a) + abs(y - b) > 25 for a, b, *_ in kept):
                kept.append((x, y, z, kind))
        cnt = collections.Counter((round(x / 150), round(y / 150)) for x, y, *_ in pts)
        cell = cnt.most_common(1)[0][0]
        main = next((p for p in kept if p[3]), None) or next(p for p in kept if (round(p[0] / 150), round(p[1] / 150)) == cell)
        if cat in ("missions", "locked missions"):
            locked = cat == "locked missions"
            add(cat, label, main, "medium" if n else "low", "mission start (densest script spot)" + (", must be found: " + why if locked else ""), src, locked)
            for x, y, z, kind in kept[:40]:
                if (x, y, z, kind) == main:
                    continue
                if kind and kind[0] == "objective / locate" and not blip:
                    add("secret objectives", "%s: objective" % label, (x, y, z), kind[1], "locate check, no game blip", src, True)
                    continue
                add("mission spots", "%s: %s" % (label, kind[0] if kind else "spot"), (x, y, z), kind[1] if kind else "low", "in-mission location", src)
        elif cat in ("collectibles", "hidden collectibles"):
            for i, (x, y, z, kind) in enumerate(kept[:120]):
                add(cat, "%s #%d" % (label, i + 1), (x, y, z), kind[1] if kind else "low", kind[0] if kind else "script spot", src, cat != "collectibles")
        elif cat in ("discoverables", "ambient characters"):
            add(cat, label, main, "medium" if n else "low", ("discoverable or secret" if cat == "discoverables" else "ambient character"), src, True)
            for x, y, z, kind in kept[1:6]:
                if kind:
                    add(cat, "%s: %s" % (label, kind[0]), (x, y, z), kind[1], "", src, True)
        else:
            add(cat, label, main, "medium" if n else "low", main[3][0] if main[3] else "script spot", src)
            if cat == "unidentified":
                continue
            for x, y, z, kind in kept[1:6]:
                if kind:
                    add(cat, "%s: %s" % (label, kind[0]), (x, y, z), kind[1], "", src)
    return out, scatter


def standard_places(R, entries, lm):
    std = []
    for s in R.get("standard", []):
        if "landmark" in s and s["landmark"] in lm:
            std.append((s["name"], lm[s["landmark"]], "medium", s.get("why", "landmark")))
        elif "script" in s:
            e = next((e for e in entries if e["src"].split(" ")[0] == s["script"]), None)
            if e:
                std.append((s["name"], (e["x"], e["y"], e["z"]), "low", "from " + s["script"]))
    real = [e for e in entries if e["cat"] not in ("unidentified", "landmarks", "standard")]
    if real:
        hi = max(real, key=lambda e: e["z"])
        std.append(("Highest scripted point", (hi["x"], hi["y"], hi["z"]), "medium", "max z of all script spots: " + hi["name"]))
    return [entry("standard", nm, p, c, why, "derived") for nm, p, c, why in std]


# ---------------------------------------------------------------------------------------------
# clean up: normalise, bounds, dedupe, unique names, stable ids

def bounds_of(A, doc=None):
    if getattr(A, "bounds", None):
        v = [float(x) for x in A.bounds.split(",")]
        if len(v) != 4 or not (v[0] < v[2] and v[1] < v[3]):
            raise SystemExit("--bounds wants minx,miny,maxx,maxy")
        return tuple(v)
    if getattr(A, "base_bin", None):
        b = open(A.base_bin, "rb").read(28)
        if len(b) == 28 and b[:4] == b"AMB1":
            return struct.unpack("<4f", b[12:28])
        raise SystemExit("--base-bin: not an AMB1 picture")
    if doc and isinstance(doc.get("bounds"), list) and len(doc["bounds"]) == 4:
        return tuple(float(v) for v in doc["bounds"])
    return SANE_BOUNDS


def where_wrong(e, bounds):
    """Why a position cannot be used, or None."""
    x, y, z = e.get("x"), e.get("y"), e.get("z", 0.0)
    if not all(isinstance(v, (int, float)) and math.isfinite(v) for v in (x, y, z)):
        return "not finite"
    if abs(x) < 1 and abs(y) < 1:
        return "at 0,0"
    if not (bounds[0] <= x <= bounds[2] and bounds[1] <= y <= bounds[3]):
        return "outside the land"
    if not Z_RANGE[0] <= z <= Z_RANGE[1]:
        return "height out of range"
    if placeholder_like(e):
        return "placeholder (round x, y and z)"
    return None


def same_place(a, b):
    d = math.dist((a["x"], a["y"], a.get("z", 0)), (b["x"], b["y"], b.get("z", 0)))
    return (d < 2.0 and (program_of(a.get("src", "")) or a.get("src")) == (program_of(b.get("src", "")) or b.get("src"))) or (d < 25.0 and str(a.get("name", "")).lower() == str(b.get("name", "")).lower())


def placeholder_like(e):
    return e["x"] % 500 == 0 and e["y"] % 500 == 0 and float(e["z"]).is_integer()


def stable_id(e):
    key = "%s|%s|%s|%d|%d|%d" % (e["cat"], program_of(e.get("src", "")) or e.get("src", ""), e["name"].lower() if e["cat"] in ("landmarks", "interiors", "standard", "minigame maps", "scene spots") else "", round(e["x"]), round(e["y"]), round(e["z"]))
    return hashlib.sha1(key.encode()).hexdigest()[:12]


def finalize(entries, bounds, tr=None, names=None):
    """The entries ready to write, and what was dropped or changed (counts). `names`: your own
    display names for programs (rules.json "names"), used where an entry's name is the program's."""
    rep = collections.Counter()
    clean = []
    for e in entries:
        e = dict(e)
        e["cat"] = norm_cat(e.get("cat"))
        if not e["cat"]:
            rep["dropped: no category"] += 1
            continue
        e["cat"] = recategorise(e, tr)
        nm, prog = str(e.get("name") or ""), program_of(e.get("src", ""))
        if names and prog in names and nm.lower().startswith(prog):
            nm = names[prog] + nm[len(prog):]
        e["name"] = norm_name(nm) or "Unnamed %s" % e["cat"]
        e["conf"] = str(e.get("conf") or "low").lower()
        if e["conf"] not in CONF_RANK:
            e["conf"] = "low"
        e.setdefault("z", 0.0)
        why = where_wrong(e, bounds)
        if why:
            rep["dropped: " + why] += 1
            continue
        if e["cat"] in HIDDEN_CATS or e.get("hidden"):
            e["hidden"] = True
        else:
            e.pop("hidden", None)
        if not e.get("cmd"):
            c = command_for(e, tr)
            if c:
                e["cmd"] = c
        clean.append(e)
    # duplicates in one layer: the same program within 2 m, or the same name within 25 m; the
    # surer one stays. Two programs at one spot (a mission and its intro) both stay.
    clean.sort(key=lambda e: (e["cat"], -CONF_RANK[e["conf"]], e["name"].startswith("Unnamed"), e["name"], e["x"], e["y"]))
    kept, grid = [], collections.defaultdict(list)
    for e in clean:
        cx, cy = int(e["x"] // 25), int(e["y"] // 25)
        near = [o for dx in (-1, 0, 1) for dy in (-1, 0, 1) for o in grid[(e["cat"], cx + dx, cy + dy)]]
        if any(same_place(o, e) for o in near):
            rep["dropped: duplicate"] += 1
            continue
        grid[(e["cat"], cx, cy)].append(e)
        kept.append(e)
    # one name per pin in a layer (done marks and search tell them apart): numbered by position
    groups = collections.defaultdict(list)
    for e in kept:
        groups[(e["cat"], e["name"].lower())].append(e)
    for g in groups.values():
        if len(g) > 1:
            g.sort(key=lambda e: (e["x"], e["y"], e["z"]))
            for i, e in enumerate(g):
                e["name"] = "%s %d" % (e["name"], i + 1)
            rep["renamed: numbered in their layer"] += len(g)
    ids = set()
    for e in kept:
        i = stable_id(e)
        while i in ids:
            i = hashlib.sha1((i + e["name"]).encode()).hexdigest()[:12]
        ids.add(i)
        e["id"] = i
    order = ["id", "cat", "name", "x", "y", "z", "conf", "notes", "src", "hidden", "cmd", "interior", "floor", "entry", "tp"]
    kept = [{k: e[k] for k in order + sorted(set(e) - set(order)) if k in e} for e in kept]
    kept.sort(key=lambda e: (bool(e.get("hidden")), e["cat"], natural(e["name"])))
    return kept, rep


def document(entries, bounds):
    cats = collections.Counter(e["cat"] for e in entries)
    return {
        "version": 3,
        "note": "Built by map_locations.py from your own game files and the trainer's dumps; not visited in game unless noted.",
        "bounds": [round(v, 2) for v in bounds],
        "hidden_categories": sorted({e["cat"] for e in entries if e.get("hidden")}),
        "categories": dict(sorted(cats.items())),
        "locations": entries,
    }


def dumps(doc):
    """One entry per line: readable, and diffs between builds stay small."""
    head = {k: v for k, v in doc.items() if k != "locations"}
    body = ",\n".join(json.dumps(e, ensure_ascii=False) for e in doc["locations"])
    return json.dumps(head, ensure_ascii=False)[:-1] + ', "locations": [\n' + body + "\n]}\n"


# ---------------------------------------------------------------------------------------------
# --check

def check(doc, bounds):
    """(report lines, errors, warnings) for a locations.json document."""
    lines, errors, warnings = [], [], []
    L = doc.get("locations") if isinstance(doc, dict) else None
    if not isinstance(L, list):
        return ["no \"locations\" list"], ["no locations list"], []
    L = [e for e in L if isinstance(e, dict)]
    cat = collections.Counter(e.get("cat") for e in L)
    hid = collections.Counter((e.get("cat"), bool(e.get("hidden"))) for e in L)
    lines.append("%d entries in %d categories; layers: %d shown on the game's map kind, %d Altify markers (hidden)" % (len(L), len(cat), sum(1 for e in L if not e.get("hidden")), sum(1 for e in L if e.get("hidden"))))
    lines.append("bounds x %.0f..%.0f, y %.0f..%.0f, z %.0f..%.0f" % (bounds[0], bounds[2], bounds[1], bounds[3], Z_RANGE[0], Z_RANGE[1]))
    for c, n in sorted(cat.items(), key=lambda x: (-x[1], str(x[0]))):
        lines.append("  %-24s %5d  (shown %d, hidden %d)" % (c, n, hid[(c, False)], hid[(c, True)]))

    def problem(kind, items, fmt, error=True):
        if items:
            (errors if error else warnings).append("%s: %d" % (kind, len(items)))
            lines.append("%s %s: %d" % ("ERROR" if error else "warning", kind, len(items)))
            for it in items[:8]:
                lines.append("    " + fmt(it))

    show = lambda e: "%s | %s | %s, %s, %s" % (e.get("cat"), e.get("name"), e.get("x"), e.get("y"), e.get("z"))
    finite = [e for e in L if all(isinstance(e.get(k), (int, float)) and math.isfinite(e[k]) for k in ("x", "y"))]
    problem("entries without finite x and y", [e for e in L if e not in finite], show)
    problem("entries without a category", [e for e in L if not e.get("cat")], show)
    problem("entries at 0,0", [e for e in finite if where_wrong(e, bounds) == "at 0,0"], show)
    problem("entries outside the land", [e for e in finite if where_wrong(e, bounds) == "outside the land"], show)
    problem("entries with a height out of range", [e for e in finite if where_wrong(e, bounds) == "height out of range"], show)
    problem("entries deep under water (z < %.0f)" % Z_DEEP, [e for e in finite if Z_RANGE[0] <= e.get("z", 0) < Z_DEEP], show, False)
    problem("entries that look like placeholders (round x, y and z)", [e for e in finite if where_wrong(e, bounds) == "placeholder (round x, y and z)"], show)
    exact = collections.Counter((e.get("cat"), e.get("name"), e.get("x"), e.get("y"), e.get("z")) for e in L)
    problem("exact duplicates", [k for k, n in exact.items() if n > 1], str)
    names = collections.Counter((e.get("cat"), str(e.get("name", "")).lower()) for e in L)
    problem("names used more than once in a layer", [(k, n) for k, n in names.items() if n > 1], lambda x: "%s | %s (x%d)" % (x[0][0], x[0][1], x[1]))
    grid = collections.defaultdict(list)
    dup, stacked = [], []
    for e in finite:
        p = (e["x"], e["y"], e.get("z", 0))
        cx, cy = int(e["x"] // 25), int(e["y"] // 25)
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                for o in grid[(e.get("cat"), cx + dx, cy + dy)]:
                    if same_place(o, e):
                        dup.append((o, e))
                    elif math.dist(p, (o["x"], o["y"], o.get("z", 0))) < 2.0:
                        stacked.append((o, e))
        grid[(e.get("cat"), cx, cy)].append(e)
    pair = lambda x: "%s  ~  %s" % (show(x[0]), x[1].get("name"))
    problem("duplicates in one layer (same program within 2 m, or same name within 25 m)", dup, pair)
    problem("pins of different programs stacked within 2 m in one layer", stacked, pair, False)
    problem("missing names", [e for e in L if not str(e.get("name", "")).strip()], show)
    problem("names not normalised (lower case start, underscores, extra spaces)", [e for e in L if e.get("name") and e["name"] != norm_name(e["name"])], show)
    problem("categories not normalised (case, dashes, underscores)", sorted({c for c in cat if c and c != norm_cat(c)}), str)
    problem("categories with one entry", sorted(c for c, n in cat.items() if n == 1), str, False)
    problem("Altify marker layers not flagged hidden", sorted({e.get("cat") for e in L if e.get("cat") in HIDDEN_CATS and not e.get("hidden")}), str)
    ids = collections.Counter(e.get("id") for e in L)
    problem("entries without an id", [e for e in L if not e.get("id")], show)
    problem("ids used twice", [k for k, n in ids.items() if k and n > 1], str)
    rooms = [e for e in L if e.get("interior")]
    lines.append("interiors: %d (with a floor %d, with an entry point %d)" % (len(rooms), sum(1 for e in rooms if isinstance(e.get("floor"), (int, float))), sum(1 for e in rooms if isinstance(e.get("entry"), list))))
    problem("interiors without a floor height", [e for e in rooms if not isinstance(e.get("floor"), (int, float))], show)
    problem("interiors without an entry point outside (teleport goes inside)", [e for e in rooms if not isinstance(e.get("entry"), list) and e.get("tp", True)], show, False)
    problem("entry points that are not x, y, z", [e for e in rooms if "entry" in e and not (isinstance(e["entry"], list) and len(e["entry"]) == 3)], show)
    cmds = [e for e in L if e.get("cmd")]
    lines.append("entries with a trainer command: %d" % len(cmds))
    problem("commands that do not start with /", [e for e in cmds if not str(e["cmd"]).startswith("/")], show)
    lines.append("%d error(s), %d warning(s)" % (len(errors), len(warnings)))
    return lines, errors, warnings


# ---------------------------------------------------------------------------------------------

def parse_args(argv):
    ap = argparse.ArgumentParser(description="Builds or checks locations.json for Altify M.A.P")
    ap.add_argument("--check", metavar="LOCATIONS_JSON")
    ap.add_argument("--from", dest="base_json", metavar="LOCATIONS_JSON", help="start from an existing locations.json")
    for a in ("scripts", "natives", "names", "rules", "out", "landmarks", "eventspots", "events-table", "eventlog", "eventdefs", "bounds", "base-bin"):
        ap.add_argument("--" + a)
    ap.add_argument("--worldsmith", action="append", default=[])
    A = ap.parse_args(argv)
    if not A.check:
        if not A.out:
            ap.error("--out is needed (or --check)")
        if not A.scripts and not A.base_json:
            ap.error("--scripts (with --natives, --names, --rules) or --from is needed")
        if A.scripts and not (A.natives and A.names and A.rules):
            ap.error("--scripts needs --natives, --names and --rules")
    return A


def main(argv=None):
    A = parse_args(sys.argv[1:] if argv is None else argv)
    if A.check:
        try:
            doc = json.load(open(A.check, encoding="utf-8-sig"))
        except (OSError, ValueError) as e:
            print("not readable: %s" % e)
            return 2
        lines, errors, _ = check(doc, bounds_of(A, doc))
        print("\n".join(lines))
        return 1 if errors else 0
    R = json.load(open(A.rules, encoding="utf-8")) if A.rules else {}
    tr = Trainer(A.worldsmith)
    entries, scatter = [], set()
    if A.scripts:
        entries, scatter = scan_scripts(A, R, tr)
    extra, lm = sources(A, tr, R)
    made = {norm_cat(e["cat"]) for e in extra}
    if R.get("standard") or A.scripts:
        made.add("standard")
    if A.base_json:
        # the old file's entries, except the layers the sources here build again
        base = json.load(open(A.base_json, encoding="utf-8-sig"))
        old = [e for e in base.get("locations", []) if isinstance(e, dict)]
        entries += [e for e in old if recategorise(dict(e, cat=norm_cat(e.get("cat"))), tr) not in made]
    entries += extra
    if "standard" in made:
        entries += standard_places(R, entries, lm)
    bounds = bounds_of(A)
    final, rep = finalize(entries, bounds, tr, R.get("names"))
    doc = document(final, bounds)
    os.makedirs(A.out, exist_ok=True)
    with open(os.path.join(A.out, "locations.json"), "w", encoding="utf-8", newline="\n") as f:
        f.write(dumps(doc))
    if scatter:
        json.dump(sorted(scatter), open(os.path.join(A.out, "scatter.json"), "w"), separators=(",", ":"))
    for k, n in sorted(rep.items()):
        print("%s: %d" % (k, n))
    lines, errors, _ = check(doc, bounds)
    print("\n".join(lines))
    print(len(final), "locations ->", os.path.join(A.out, "locations.json"))
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
