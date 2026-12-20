"""Build overlay assets from the PUBG.PLUS marker data.

- data/raw/pubgplus/        : decoded PUBG.PLUS map data (see README)
- assets/maps/<Map>.jpg     : 2048px base maps from PUBG Bridge official tiles
- assets/maps.json          : normalized marker data for the Rust overlay

Run: python -I tools/build_assets.py [--data-only] [--only erangel,miramar]
"""
from __future__ import annotations

import concurrent.futures
import json
import pathlib
import sys
import tempfile
import time
import urllib.request

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[1]
RAW_DIR = ROOT / "data" / "raw"
PUBGPLUS_DIR = RAW_DIR / "pubgplus"
ASSET_DIR = ROOT / "assets"
MAP_DIR = ASSET_DIR / "maps"
CACHE_DIR = pathlib.Path(tempfile.gettempdir()) / "pubg-markup-official-maps"

OFFICIAL_INDEX_URL = "https://prod-live-images.playbattlegrounds.com/index.json"
OFFICIAL_CDN = "https://prod-live-images.playbattlegrounds.com"
OFFICIAL_TILE_SIZE = 2048
OFFICIAL_TILE_N = 4
MAP_SIZE = OFFICIAL_TILE_SIZE  # output size, 2048
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) pubg-markup/0.1"

# PUBG.PLUS stores marker coordinates in 1/256 map units. The site places them
# at u = y / 256, v = -x / 256 (north up), which matches the official map
# renders pixel for pixel, so no extra image alignment is needed.
POINT_UNITS = 256.0

# kind, PUBG.PLUS category labels (Chinese or English, matched exactly against
# the label without its "固刷" suffix so that e.g. 随机载具2 is not taken for
# 载具2), legend label.  Type keys are resolved from the captured /map/list.
KINDS = [
    ("vehicle1", ("载具1", "vehicle1"), "载具1"),
    ("vehicle2", ("载具2", "vehicle2"), "载具2"),
    ("garage", ("车库", "garage"), "车库"),
    ("secret", ("密室", "secret rooms", "secret room"), "密室"),
]

# id, Chinese name, English name, PUBG.PLUS map key (also the image name)
MAPS = [
    ("erangel", "艾伦格", "Erangel", "Erangel"),
    ("miramar", "米拉玛", "Miramar", "Miramar"),
    ("taego", "泰戈", "Taego", "Taego"),
    ("vikendi", "维寒迪", "Vikendi", "Vikendi"),
    ("rondo", "荣都", "Rondo", "Rondo"),
    ("deston", "帝斯顿", "Deston", "Deston"),
]

def fetch(url: str, retries: int = 4) -> bytes:
    last = None
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=45) as resp:
                return resp.read()
        except Exception as exc:  # noqa: BLE001 - download retry
            last = exc
            time.sleep(0.6 * (attempt + 1))
    raise RuntimeError(f"download failed: {url}: {last}")


def norm(x: float, y: float) -> tuple[float, float]:
    """PUBG.PLUS [x, y] in 1/256 map units -> [0,1] (north up)."""
    u = min(1.0, max(0.0, y / POINT_UNITS))
    v = min(1.0, max(0.0, -x / POINT_UNITS))
    return u, v


def load_types() -> tuple[list[dict], dict[str, list[dict]]]:
    path = PUBGPLUS_DIR / "types.json"
    if not path.exists():
        raise SystemExit(f"missing raw data: {path} (see tools/pubgplus_decode.py)")
    doc = json.loads(path.read_text(encoding="utf-8"))
    return doc["types"], doc.get("maps", {})


def base_label(text: object) -> str:
    """Category label without the site's fixed-spawn suffix, lowercased."""
    label = str(text or "").strip()
    for suffix in ("(固刷)", "(fixed)"):
        if label.lower().endswith(suffix):
            label = label[: -len(suffix)].strip()
            break
    return label.lower()


def kinds_for(types: list[dict]) -> list[tuple[str, list[str], str]]:
    """Map configured kind labels to the API's current type keys.

    Labels are compared exactly (minus the 固刷 suffix): the API has
    categories such as 随机载具2 and 圣柱军团保安巡逻车 that a substring
    match would wrongly pull in.
    """
    out = []
    for kind, hints, legend in KINDS:
        wanted = {hint.lower() for hint in hints}
        keys = [t["key"] for t in types
                if base_label(t.get("name_zh")) in wanted
                or base_label(t.get("name_en")) in wanted]
        keys = list(dict.fromkeys(keys))
        if not keys:
            raise SystemExit(f"no PUBG.PLUS category matching {hints!r}")
        out.append((kind, keys, legend))
    return out


def build_markers() -> dict:
    types, per_map_types = load_types()
    kinds = kinds_for(types)
    maps_out = []
    for map_id, cn, en, api_name in MAPS:
        by_kind: dict[str, list[dict]] = {}
        seen: dict[str, set[tuple[float, float]]] = {}
        expected = {e["typeKey"]: e["count"]
                    for e in per_map_types.get(api_name, [])}
        for kind, keys, _label in kinds:
            seen.setdefault(kind, set())
            for key in keys:
                path = PUBGPLUS_DIR / api_name / f"{key}.json"
                if not path.exists():
                    if expected.get(key, 0) == 0:
                        continue
                    print(f"warning: missing {path.relative_to(ROOT)}",
                          file=sys.stderr)
                    continue
                raw = json.loads(path.read_text(encoding="utf-8"))
                if expected.get(key) is not None and expected[key] != len(raw):
                    print(f"  note {cn} {key}: {len(raw)} points, "
                          f"map/list says {expected[key]}", file=sys.stderr)
                for item in raw:
                    u, v = norm(float(item[0]), float(item[1]))
                    uv = (round(u, 6), round(v, 6))
                    if uv in seen[kind]:
                        continue
                    seen[kind].add(uv)
                    by_kind.setdefault(kind, []).append(
                        {"kind": kind, "u": uv[0], "v": uv[1]})

        points = []
        legend = []
        for kind, _keys, label in kinds:
            pts = sorted(by_kind.get(kind, []), key=lambda p: (p["v"], p["u"]))
            if not pts:
                continue
            legend.append({"kind": kind, "label": label, "count": len(pts)})
            points.extend(pts)
        if not points:
            raise SystemExit(f"no points for {cn}")

        maps_out.append({
            "id": map_id,
            "name_cn": cn,
            "name_en": en,
            "image": f"maps/{api_name}.jpg",
            "tile_key": api_name,
            "legend": legend,
            "points": points,
        })
        print(f"{cn:<4} {sum(x['count'] for x in legend):>3} points -> {api_name}.jpg")
    return {"maps": maps_out}


def official_root() -> tuple[str, str, str]:
    """Return (build CDN root, build version, image version).

    The map-image folder is named after the map target version, e.g. the
    2026-12 build uses 2612 (yy + mm).
    """
    index = json.loads(fetch(OFFICIAL_INDEX_URL).decode("utf-8"))
    version = index["version"]
    release = index.get("releaseDate", "")
    image_version = release[2:4] + release[5:7] if len(release) >= 7 else ""
    return f"{OFFICIAL_CDN}/{version}", version, image_version


def official_tile_url(root: str, image_version: str, tile_key: str, n: int) -> str:
    key = tile_key.lower()
    return (f"{root}/webreplay/map-images/{image_version}/{key}/"
            f"{key}_{n:02d}.jpg")


def url_ok(url: str) -> bool:
    req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": UA})
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.status == 200
    except Exception:  # noqa: BLE001 - a missing candidate is expected
        return False


def pick_image_version(root: str, image_version: str) -> str:
    for candidate in [v for v in (image_version, "default") if v]:
        if url_ok(official_tile_url(root, candidate, "ERANGEL", 1)):
            if candidate != image_version:
                print(f"warning: image version {image_version!r} not found, "
                      f"falling back to {candidate!r}; maps may be stale",
                      file=sys.stderr)
            return candidate
    raise SystemExit("official map images not found; check the CDN or pass "
                     "--image-version")


def requested_image_version() -> str | None:
    for i, arg in enumerate(sys.argv):
        if arg == "--image-version" and i + 1 < len(sys.argv):
            return sys.argv[i + 1]
        if arg.startswith("--image-version="):
            return arg.split("=", 1)[1]
    return None


def selected_tile_keys() -> set[str] | None:
    for i, arg in enumerate(sys.argv):
        if arg == "--only" and i + 1 < len(sys.argv):
            value = sys.argv[i + 1]
        elif arg.startswith("--only="):
            value = arg.split("=", 1)[1]
        else:
            continue
        return {part.strip().upper() for part in value.split(",") if part.strip()}
    return None


def official_tile_path(image_version: str, tile_key: str, n: int) -> pathlib.Path:
    return CACHE_DIR / image_version / tile_key.lower() / f"{n:02d}.jpg"


def download_official_tile(root: str, image_version: str, tile_key: str,
                           n: int) -> pathlib.Path:
    path = official_tile_path(image_version, tile_key, n)
    if path.exists() and path.stat().st_size > 0:
        return path
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(fetch(official_tile_url(root, image_version, tile_key, n)))
    return path


def build_base_map(root: str, image_version: str, tile_key: str) -> pathlib.Path:
    out_path = MAP_DIR / f"{tile_key}.jpg"
    size = OFFICIAL_TILE_SIZE
    canvas = Image.new("RGB", (size * OFFICIAL_TILE_N,) * 2, (18, 22, 28))
    jobs = list(range(1, OFFICIAL_TILE_N * OFFICIAL_TILE_N + 1))
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        paths = list(pool.map(
            lambda n: download_official_tile(root, image_version, tile_key, n),
            jobs))
    for n, path in zip(jobs, paths):
        with Image.open(path) as raw:
            img = raw.convert("RGB")
            if img.size != (size, size):
                raise SystemExit(f"unexpected tile size {img.size}: {path}")
            row, col = divmod(n - 1, OFFICIAL_TILE_N)
            canvas.paste(img, (col * size, row * size))
    if canvas.size != (MAP_SIZE, MAP_SIZE):
        canvas = canvas.resize((MAP_SIZE, MAP_SIZE), Image.LANCZOS)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_path, "JPEG", quality=90, optimize=True, progressive=True)
    print(f"  saved {out_path.relative_to(ROOT)} "
          f"({out_path.stat().st_size // 1024} KiB)")
    return out_path


def main() -> None:
    ASSET_DIR.mkdir(parents=True, exist_ok=True)
    MAP_DIR.mkdir(parents=True, exist_ok=True)
    data = build_markers()
    (ASSET_DIR / "maps.json").write_text(
        json.dumps(data, ensure_ascii=False, indent=1), encoding="utf-8")
    if "--data-only" not in sys.argv:
        root, build_version, image_version = official_root()
        image_version = requested_image_version() or image_version
        image_version = pick_image_version(root, image_version)
        print(f"base maps: build {build_version}, images {image_version}")
        only = selected_tile_keys()
        for _map_id, _cn, _en, api_name in MAPS:
            if only and api_name.upper() not in only:
                continue
            build_base_map(root, image_version, api_name)
    total = sum(len(m["points"]) for m in data["maps"])
    print(f"done: {len(data['maps'])} maps, {total} points")


if __name__ == "__main__":
    main()
