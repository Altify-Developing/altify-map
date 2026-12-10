# Tests for map_locations.py: python -m pytest tools -q -p no:cacheprovider
# Every input here is made up; nothing comes from the game.
import json, os, random, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import map_locations as ml  # noqa: E402

BOUNDS = (-1000.0, -1000.0, 1000.0, 1000.0)


def e(cat, name, x, y, z=5.0, src="prog 0x00000001", **kw):
    return dict(cat=cat, name=name, x=x, y=y, z=z, conf=kw.pop("conf", "medium"), notes="", src=src, **kw)


def fake_checkout(root):
    src = root / "core" / "src"
    src.mkdir(parents=True)
    (src / "randevents.rs").write_text('pub const EVENTS: [(&str, &str); 3] = [\n    ("Car fire", "carfire"),\n    ("Street racer meet", "streetracermeet"),\n    ("Unnamed", "0x1234ABCD"),\n];\n', encoding="utf-8")
    (src / "robbery.rs").write_text('pub const TARGETS: [(&str, &str); 2] = [\n    ("Stickup", "shopstickup"),\n    ("Bank job", "bankjob"),\n];\n', encoding="utf-8")
    (src / "eventmap.rs").write_text('pub(crate) const LINKS: &[(&str, &[&str], &[u32])] = &[\n    ("carfire", &["carfirebig"], &[0x0bad_f00d]),\n];\n', encoding="utf-8")
    (src / "scenespot.rs").write_text('const TABLE: &str = "\nstage | Club: stage | 10.5 | 20.5 | 3.25 | - | the club | inside | high | dance\nyard  | Yard: corner | 30 | 40 | 2 | 90 |  | outside | low |\n";\n', encoding="utf-8")
    (src / "maps.rs").write_text('const MAPS: [Map; 1] = [\n    Map { name: "Side Map", parts: [0x1, 0x2], at: [500.5, -400.25, 12.0] },\n];\n', encoding="utf-8")
    (src / "teleports.rs").write_text('pub const PLACES: [&str; 2] = [\n    "Harbour",\n    "Hill Top",\n];\npub const BASE: usize = 1;\nfn d() { a[0] = Some([100.0, 100.0, 2.0]); a[1] = Some([-200.0, 300.0, 80.0]); }\n', encoding="utf-8")
    return root


# ---- names ----

def test_names_and_categories_are_normalised():
    assert ml.norm_cat(" Mission-Spots ") == "mission spots"
    assert ml.norm_cat("hidden__collectibles") == "hidden collectibles"
    assert ml.norm_name("  carfire   intro ") == "Carfire intro"
    assert ml.norm_name("script 0x0045711D") == "Unnamed script 0x0045711D"
    assert ml.norm_name("big_shop") == "Big shop"
    assert ml.norm_name("Éclair") == "Éclair" and ml.norm_name("éclair") == "Éclair"
    assert ml.norm_name("#1 spot") == "#1 spot"
    assert sorted(["spot 10", "spot 2", "Spot 1"], key=ml.natural) == ["Spot 1", "spot 2", "spot 10"]
    assert ml.program_of("carfire 0x12345678") == "carfire"
    assert ml.program_of("derived") == "" and ml.program_of("? 0x1") == "" and ml.program_of("") == ""


def test_joaat_matches_the_trainer():
    # the trainer's own test value (randevents.rs): joaat("streetracermeet") == 0xED912B03
    assert ml.joaat("streetracermeet") == 0xED912B03
    assert ml.joaat("StreetRacerMeet") == 0xED912B03
    assert ml.program_hash("0x1234ABCD") == 0x1234ABCD


# ---- the trainer's source ----

def test_reads_the_trainer_source(tmp_path):
    tr = ml.Trainer([str(fake_checkout(tmp_path / "ws"))])
    assert tr.events == [("Car fire", "carfire"), ("Street racer meet", "streetracermeet"), ("Unnamed", "0x1234ABCD")]
    assert tr.robberies == [("Stickup", "shopstickup"), ("Bank job", "bankjob")]
    assert tr.program(ml.joaat("carfirebig")) == "carfire" and tr.program(0x0BADF00D) == "carfire"
    assert tr.program(0x1234ABCD) == "0x1234ABCD" and tr.program(ml.joaat("bankjob")) == "bankjob"
    assert [r["name"] for r in tr.scenespots] == ["stage", "yard"] and tr.scenespots[0]["at"] == [10.5, 20.5, 3.25]
    assert tr.minigames == [("Side Map", [500.5, -400.25, 12.0])]
    assert tr.landmarks == {"Harbour": (100.0, 100.0, 2.0), "Hill Top": (-200.0, 300.0, 80.0)}
    # a missing checkout reads as empty, a later one fills in
    assert ml.Trainer([str(tmp_path / "nothing")]).events == []
    assert ml.Trainer([str(tmp_path / "nothing"), str(tmp_path / "ws")]).events == tr.events


def test_reads_the_trainer_files():
    assert ml.parse_landmarks_txt("# c\nA = 1, 2, 3\nbad = x\nB=4,5\n=1,2,3\nC=-1.5,2,0.5") == {"A": (1.0, 2.0, 3.0), "C": (-1.5, 2.0, 0.5)}
    spots = ml.parse_eventspots("# head\nmeet 1 2 3 4 5 6  # The meet\nlone 7 8 9\nbad x y z\n\nshort 1 2")
    assert spots == [("meet", "The meet", [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]), ("lone", "lone", [[7.0, 8.0, 9.0]]), ("short", "short", [])]
    log = "\n".join([
        "[1.0] events: def name 0x6a4611bb kind 0x85e2c250 mode 1 flags 0x4603 group 0x0 at -2261,-5562,3 (9 m) id 1d ids [0xefc483d2, 0x8b472fd0] parts 6 idle",
        "[1.1] events: def name 0x00000002 kind 0x00000003 mode 1 at 10.5,-20,4 (9 m) id 1d ids [] parts 2 idle",
        "[1.2] something else at 1,2,3",
    ])
    got = ml.parse_eventlog(log)
    assert got[0] == ([0x6A4611BB, 0x85E2C250, 0xEFC483D2, 0x8B472FD0], (-2261.0, -5562.0, 3.0))
    assert got[1] == ([2, 3], (10.5, -20.0, 4.0)) and len(got) == 2
    assert ml.parse_eventdefs("0x0000000A\t1\t2\t3\ncarfire 4 5 6\n# c\nbad\t1\t2") == [([10], (1.0, 2.0, 3.0)), ([ml.joaat("carfire")], (4.0, 5.0, 6.0))]


# ---- clean up ----

def test_bad_positions_are_dropped_and_counted():
    out, rep = ml.finalize([
        e("shops", "a", 0.2, -0.4),
        e("shops", "b", 5000, 10),
        e("shops", "c", 10, 10, z=-900),
        e("shops", "d", 500, 500, z=100),
        e("shops", "e", float("nan"), 3),
        e("", "f", 10, 10),
        e("shops", "ok", 12.5, 13.5),
    ], BOUNDS)
    assert [x["name"] for x in out] == ["Ok"]
    assert rep == {"dropped: at 0,0": 1, "dropped: outside the land": 1, "dropped: height out of range": 1, "dropped: placeholder (round x, y and z)": 1, "dropped: not finite": 1, "dropped: no category": 1}


def test_duplicates_go_but_two_programs_at_one_spot_stay():
    out, rep = ml.finalize([
        e("missions", "heist", 100, 100, conf="low", src="heist 0x1"),
        e("missions", "heist again", 101, 100.5, conf="high", src="heist 0x1"),  # same program, 1 m: the surer stays
        e("missions", "heist intro", 100.5, 100, src="heistintro 0x2"),  # another program at the spot
        e("missions", "far heist", 300, 300, src="x 0x3"),
        e("missions", "Far heist", 310, 305, src="y 0x4"),  # same name 11 m away
        e("shops", "heist", 100, 100, src="heist 0x1"),  # another layer
    ], BOUNDS)
    names = sorted((x["cat"], x["name"]) for x in out)
    assert names == [("missions", "Far heist"), ("missions", "Heist again"), ("missions", "Heist intro"), ("shops", "Heist")]
    assert rep["dropped: duplicate"] == 2


def test_names_are_unique_in_a_layer_and_ids_are_stable():
    rows = [e("mission spots", "job: spot", 100 + i * 40, 50, src="job 0x9") for i in range(5)] + [e("shops", "job: spot", 0, 200)]
    out, rep = ml.finalize(rows, BOUNDS)
    spots = [x["name"] for x in out if x["cat"] == "mission spots"]
    assert spots == ["Job: spot 1", "Job: spot 2", "Job: spot 3", "Job: spot 4", "Job: spot 5"]
    assert [x for x in out if x["cat"] == "shops"][0]["name"] == "Job: spot", "one of its name in its layer: no number"
    assert rep["renamed: numbered in their layer"] == 5
    ids = {x["name"]: x["id"] for x in out}
    assert len(set(ids.values())) == len(out)
    # the same input in another order, and a rebuild, give the same ids and names
    shuffled = rows[:]
    random.Random(7).shuffle(shuffled)
    again, _ = ml.finalize(shuffled, BOUNDS)
    assert {x["name"]: x["id"] for x in again} == ids
    assert ml.finalize(out, BOUNDS)[0] == out, "a finished file goes through unchanged"


def test_hidden_flags_commands_and_layers(tmp_path):
    tr = ml.Trainer([str(fake_checkout(tmp_path / "ws"))])
    out, _ = ml.finalize([
        e("events", "car fire", 10, 10, src="carfire 0x1"),
        e("event triggers", "Street racer meet (spot 1)", 20, 20, src="streetracermeet"),
        e("robberies", "Stickup (spot 1)", 30, 30, src="shopstickup", hidden=False) | {"notes": "eventspots"},
        e("robberies", "bankjob", 40, 40, src="bankjob 0x5"),
        e("landmarks", "Hill Top", 50, 50, src="teleports.rs"),
        e("missions", "secret", 60, 60, src="secret 0x6", hidden=True),
        e("shops", "shop", 70, 70),
        e("events", "unknown program", 80, 80, src="nosuch 0x7"),
    ], BOUNDS, tr)
    by = {x["name"]: x for x in out}
    assert by["Car fire"]["hidden"] and by["Car fire"]["cmd"] == "/event start carfire"
    assert by["Street racer meet (spot 1)"]["cat"] == "street racer meets" and by["Street racer meet (spot 1)"]["cmd"] == "/event start streetracermeet"
    assert by["Stickup (spot 1)"]["cat"] == "robbery spots" and by["Stickup (spot 1)"]["hidden"] and by["Stickup (spot 1)"]["cmd"] == "/rob start shopstickup"
    assert by["Bankjob"]["cat"] == "robberies" and "hidden" not in by["Bankjob"] and by["Bankjob"]["cmd"] == "/rob start bankjob"
    assert by["Hill Top"]["hidden"] and by["Hill Top"]["cmd"] == '/tp "Hill Top"'
    assert by["Secret"]["hidden"], "a hidden flag from the source stays"
    assert "hidden" not in by["Shop"] and "cmd" not in by["Shop"]
    assert "cmd" not in by["Unknown program"], "no command for a program the trainer does not list"


def test_display_names_from_the_rules():
    out, _ = ml.finalize([e("missions", "airportheist intro", 10, 10, src="airportheist 0x1"), e("missions", "other", 20, 20, src="airportheist 0x1")], BOUNDS, None, {"airportheist": "Airport heist"})
    assert sorted(x["name"] for x in out) == ["Airport heist intro", "Other"]


# ---- the markers ----

class Args:
    def __init__(self, **kw):
        self.eventlog = self.eventdefs = self.eventspots = self.landmarks = None
        self.__dict__.update(kw)


def test_markers_from_every_source(tmp_path):
    tr = ml.Trainer([str(fake_checkout(tmp_path / "ws"))])
    (tmp_path / "ws.log").write_text(
        "events: def name 0x%08x kind 0x1 mode 1 at 100,100,5 (1 m) id x ids [] parts 1\n" % ml.joaat("carfirebig")
        + "events: def name 0x2 kind 0x3 mode 1 at 101,100,5 (1 m) id x ids [0x%08x] parts 1\n" % ml.joaat("carfire")
        + "events: def name 0x2 kind 0x3 mode 1 at 300,300,5 (1 m) id x ids [0x0badf00d] parts 1\n"
        + "events: def name 0x9 kind 0x9 mode 1 at 400,400,5 (1 m) id x ids [] parts 1\n", encoding="utf-8")
    (tmp_path / "spots.txt").write_text("streetracermeet 10 10 1 20 20 1 # Street racer meet\nshopstickup 30 30 1 # Stickup\ncarfire 40 40 1 # Car fire\n", encoding="utf-8")
    (tmp_path / "lm.txt").write_text("Harbour = 110, 110, 3\nMine = 5, 600, 1\n", encoding="utf-8")
    rules = {"interiors": [{"name": "Bank vault", "at": [200, 200, -10], "entry": [210, 190, 2]}]}
    out, lm = ml.sources(Args(eventlog=str(tmp_path / "ws.log"), eventspots=str(tmp_path / "spots.txt"), landmarks=str(tmp_path / "lm.txt")), tr, rules)
    final, _ = ml.finalize(out, BOUNDS, tr)
    cats = {}
    for x in final:
        cats.setdefault(x["cat"], []).append(x)
    assert all(x.get("hidden") for x in final), "every one of these is an Altify marker"
    starts = cats["event starts"]
    assert [x["name"] for x in starts] == ["Car fire: start 1", "Car fire: start 2"], "1 m apart is one start; an unknown hash is none"
    assert all(x["cmd"] == "/event start carfire" for x in starts)
    assert [x["name"] for x in cats["street racer meets"]] == ["Street racer meet (spot 1)", "Street racer meet (spot 2)"]
    assert cats["robbery spots"][0]["cmd"] == "/rob start shopstickup"
    assert cats["event triggers"][0]["cmd"] == "/event start carfire"
    scene = {x["name"]: x for x in cats["scene spots"]}
    assert scene["Club: stage"]["cmd"] == "/scenespot stage" and scene["Club: stage"]["interior"] and scene["Club: stage"]["floor"] == 3.25
    assert "interior" not in scene["Yard: corner"]
    rooms = {x["name"]: x for x in cats["interiors"]}
    assert rooms["The club"]["floor"] == 3.25 and "entry" not in rooms["The club"]
    assert rooms["Bank vault"]["entry"] == [210, 190, 2] and rooms["Bank vault"]["floor"] == -10
    side = cats["minigame maps"][0]
    assert side["tp"] is False and side["interior"] and "Minigame maps" in side["notes"]
    assert {x["name"] for x in cats["landmarks"]} == {"Harbour", "Hill Top", "Mine"}, "landmarks.txt overrides the defaults by name"
    assert lm["Harbour"] == (110.0, 110.0, 3.0)
    lines, errors, warnings = ml.check(ml.document(final, BOUNDS), BOUNDS)
    assert errors == [], lines
    assert any("interiors without an entry point" in w for w in warnings)


# ---- --check ----

def test_check_finds_every_kind_of_problem():
    doc = {"locations": [
        e("Mission-Spots", "job: spot", 10, 10),
        e("Mission-Spots", "job: spot", 300, 10),
        e("shops", "", 20, 20),
        e("shops", "a", 0, 0),
        e("shops", "b", 9000, 0),
        e("shops", "c", 30, 30, z=4000),
        e("shops", "d", 40, 40, src="d"),
        e("shops", "d2", 40.5, 40, src="d"),
        e("events", "e", 50, 50),
        e("interiors", "room", 60, 60, interior=True),
        e("lonely", "only one", 70, 70, cmd="event start x"),
        "not an entry",
    ]}
    lines, errors, warnings = ml.check(doc, BOUNDS)
    text = "\n".join(errors)
    for kind in ("at 0,0", "outside the land", "height out of range", "names used more than once", "duplicates in one layer", "missing names", "names not normalised",
                 "categories not normalised", "Altify marker layers not flagged hidden", "without an id", "interiors without a floor", "do not start with /"):
        assert kind in text, kind
    assert any("categories with one entry" in w for w in warnings)
    assert ml.check({"places": []}, BOUNDS)[1] == ["no locations list"]


def test_check_mode_exit_codes(tmp_path, capsys):
    good, _ = ml.finalize([e("shops", "a", 10, 10), e("shops", "b", 20, 20)], BOUNDS)
    (tmp_path / "good.json").write_text(ml.dumps(ml.document(good, BOUNDS)), encoding="utf-8")
    (tmp_path / "bad.json").write_text(json.dumps({"locations": [e("shops", "a", 0, 0)]}), encoding="utf-8")
    (tmp_path / "broken.json").write_text("{", encoding="utf-8")
    assert ml.main(["--check", str(tmp_path / "good.json")]) == 0
    assert "0 error(s)" in capsys.readouterr().out
    assert ml.main(["--check", str(tmp_path / "bad.json")]) == 1
    assert "ERROR entries at 0,0: 1" in capsys.readouterr().out
    assert ml.main(["--check", str(tmp_path / "broken.json")]) == 2
    # the bounds written into a built file are used by --check
    assert json.loads(ml.dumps(ml.document(good, BOUNDS)))["bounds"] == list(BOUNDS)


def test_base_picture_bounds(tmp_path):
    import struct
    (tmp_path / "b.bin").write_bytes(b"AMB1" + struct.pack("<II4f", 1, 1, -5.0, -6.0, 7.0, 8.0) + b"\0")
    assert ml.bounds_of(Args(bounds=None, base_bin=str(tmp_path / "b.bin"))) == (-5.0, -6.0, 7.0, 8.0)
    assert ml.bounds_of(Args(bounds="-1,-2,3,4", base_bin=None)) == (-1.0, -2.0, 3.0, 4.0)
    assert ml.bounds_of(Args(bounds=None, base_bin=None), {"bounds": [1, 2, 3, 4]}) == (1.0, 2.0, 3.0, 4.0)
    assert ml.bounds_of(Args(bounds=None, base_bin=None)) == ml.SANE_BOUNDS


# ---- whole runs ----

def test_refresh_an_existing_file(tmp_path):
    ws = fake_checkout(tmp_path / "ws")
    old = {"version": 2, "locations": [
        e("mission-spots", "job: spot", 10, 10, src="job 0x1"),
        e("mission-spots", "job: spot", 200, 10, src="job 0x1"),
        e("event triggers", "Street racer meet (spot 1)", 20, 20, src="streetracermeet"),
        e("landmarks", "Old landmark", 30, 30, src="teleports.rs"),
        e("shops", "far away", 99999, 0),
    ]}
    (tmp_path / "old.json").write_text(json.dumps(old), encoding="utf-8")
    (tmp_path / "lm.txt").write_text("Harbour = 110, 110, 3\n", encoding="utf-8")
    out = tmp_path / "out"
    code = ml.main(["--from", str(tmp_path / "old.json"), "--out", str(out), "--worldsmith", str(ws), "--landmarks", str(tmp_path / "lm.txt"), "--bounds", "-1000,-1000,1000,1000"])
    assert code == 0
    doc = json.load(open(out / "locations.json", encoding="utf-8"))
    names = {(x["cat"], x["name"]) for x in doc["locations"]}
    assert ("mission spots", "Job: spot 1") in names and ("mission spots", "Job: spot 2") in names
    assert ("street racer meets", "Street racer meet (spot 1)") in names, "kept: no eventspots given"
    assert ("landmarks", "Old landmark") not in names and ("landmarks", "Harbour") in names, "landmarks rebuilt from the sources"
    assert not any(x["name"] == "Far away" for x in doc["locations"])
    assert doc["version"] == 3 and doc["bounds"] == [-1000, -1000, 1000, 1000]
    assert ml.main(["--check", str(out / "locations.json")]) == 0


def test_build_from_scripts(tmp_path):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    h = ml.joaat("carfire")
    (scripts / ("0x%08X.cs" % h)).write_text("void main() { rva_00000010(new Vector3(300.5f, 400.25f, 10f)); var b = new Vector3(320f, 420f, 11f); }\n", encoding="utf-8")
    (scripts / "0x00000042.cs").write_text("var p = new Vector3(5f, 5f, 1f); var q = new Vector3(-600f, 700f, 2f);\n", encoding="utf-8")
    (tmp_path / "rvamap.tsv").write_text("0x00000010\t0\tNS\tPLACE_THING\n", encoding="utf-8")
    (tmp_path / "allscn.tsv").write_text("%08X\tcarfire\n" % h, encoding="utf-8")
    (tmp_path / "rules.json").write_text(json.dumps({"kinds": {"PLACE_THING": ["pickup", "high"]}, "blip_native_contains": ["BLIP"]}), encoding="utf-8")
    ws = fake_checkout(tmp_path / "ws")
    out = tmp_path / "out"
    code = ml.main(["--out", str(out), "--scripts", str(scripts), "--natives", str(tmp_path / "rvamap.tsv"), "--names", str(tmp_path / "allscn.tsv"), "--rules", str(tmp_path / "rules.json"), "--worldsmith", str(ws), "--bounds", "-1000,-1000,1000,1000"])
    assert code == 0
    doc = json.load(open(out / "locations.json", encoding="utf-8"))
    by = {(x["cat"], x["name"]): x for x in doc["locations"]}
    assert by[("events", "Car fire")]["cmd"] == "/event start carfire" and by[("events", "Car fire")]["x"] == 300.5
    assert ("unidentified", "Unnamed script 0x00000042") in by
    assert ("standard", "Highest scripted point") in by
    assert os.path.exists(out / "scatter.json")


def test_arguments_are_checked(capsys):
    import pytest
    for argv in ([], ["--out", "x"], ["--out", "x", "--scripts", "s"]):
        with pytest.raises(SystemExit):
            ml.parse_args(argv)
    capsys.readouterr()
