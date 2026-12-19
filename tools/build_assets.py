"""Build overlay assets from the pubgmap.top marker snapshot.

- data/raw/markers_<cn>.json : raw marker snapshots (see README for source)
- assets/maps/<Map>.jpg     : stitched 2048px base maps (z=3 tiles)
- assets/maps.json          : normalized marker data for the Rust overlay

Run: python -I tools/build_assets.py
"""
from __future__ import annotations

import concurrent.futures
import io
import json
import pathlib
import sys
import tempfile
import time
import urllib.request

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[1]
RAW_DIR = ROOT / "data" / "raw"
ASSET_DIR = ROOT / "assets"
MAP_DIR = ASSET_DIR / "maps"
CACHE_DIR = pathlib.Path(tempfile.gettempdir()) / "pubg-markup-tiles"

TILE_BASE = "https://tile.nooblog.top/tile/{map}/{z}/{x}/{y}.webp"
TILE_Z = 3
TILE_SIZE = 256
TILE_N = 1 << TILE_Z
MAP_SIZE = TILE_N * TILE_SIZE  # 2048
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) pubg-markup/0.1"

# id, file, Chinese name, English name, tile key, [(kind, source type, label)]
MAPS = [
    ("erangel", "艾伦格", "艾伦格", "ERANGEL", "Erangel",
     [("vehicle", "载具", "固定载具"), ("secret", "密室", "密室")]),
    ("miramar", "米拉玛", "米拉玛", "MIRAMAR", "Miramar",
     [("vehicle", "载具", "固定载具"), ("secret", "密室", "密室")]),
    ("taego", "泰戈", "泰戈", "TAEGO", "Taego",
     [("vehicle", "载具", "固定载具"), ("secret", "密室", "密室")]),
    ("vikendi", "维寒迪", "维寒迪", "VIKENDI", "Vikendi",
     [("vehicle", "载具", "固定载具"), ("secret", "密室", "密室")]),
    ("rondo", "荣都", "荣都", "RONDO", "Rondo",
     [("vehicle", "载具", "固定载具"), ("secret", "密室", "密室")]),
    ("deston", "蒂斯顿", "帝斯顿", "DESTON", "Deston",
     [("vehicle", "载具", "固定载具"), ("secret", "安全门", "安全门")]),
]

SOURCE = ("point data: pubgmap.top snapshot (2026-03) via "
          "gitee.com/digtip/notes/VibeCoding/pubg-secret-room-atlas; "
          "base map: tile.nooblog.top")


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


def norm(lng: float, lat: float) -> tuple[float, float]:
    """pubgmap.top EPSG:4326-like values -> [0,1] map coordinates (north up)."""
    return lng / 360.0 + 0.5, lat / 180.0 + 0.5


def build_markers() -> dict:
    maps_out = []
    for map_id, raw_name, cn, en, tile_key, types in MAPS:
        raw_path = RAW_DIR / f"markers_{raw_name}.json"
        if not raw_path.exists():
            raise SystemExit(f"missing raw data: {raw_path}")
        raw = json.loads(raw_path.read_text(encoding="utf-8-sig"))

        by_type: dict[str, list[dict]] = {}
        for marker in raw:
            kind_name = marker["marker_type"]["name"]
            for kind, source_type, _label in types:
                if kind_name == source_type:
                    lng, lat = marker["latlng"]["coordinates"]
                    u, v = norm(float(lng), float(lat))
                    if not (0.0 <= u <= 1.0 and 0.0 <= v <= 1.0):
                        print(f"  skip out-of-range {cn} {lng},{lat}", file=sys.stderr)
                        continue
                    by_type.setdefault(kind, []).append(
                        {"kind": kind, "u": round(u, 6), "v": round(v, 6)})

        points = []
        legend = []
        for kind, _source_type, label in types:
            pts = sorted(by_type.get(kind, []), key=lambda p: (p["v"], p["u"]))
            legend.append({"kind": kind, "label": label, "count": len(pts)})
            points.extend(pts)
        if not points:
            raise SystemExit(f"no points for {cn}")

        maps_out.append({
            "id": map_id,
            "name_cn": cn,
            "name_en": en,
            "image": f"maps/{tile_key}.jpg",
            "tile_key": tile_key,
            "legend": legend,
            "points": points,
        })
        print(f"{cn:<4} {sum(x['count'] for x in legend):>3} points -> {tile_key}.jpg")
    return {"source": SOURCE, "maps": maps_out}


def tile_path(tile_key: str, x: int, y: int) -> pathlib.Path:
    return CACHE_DIR / tile_key / str(TILE_Z) / f"{x}_{y}.webp"


def download_tile(tile_key: str, x: int, y: int) -> tuple[int, int]:
    path = tile_path(tile_key, x, y)
    if path.exists() and path.stat().st_size > 0:
        return x, y
    path.parent.mkdir(parents=True, exist_ok=True)
    data = fetch(TILE_BASE.format(map=tile_key, z=TILE_Z, x=x, y=y))
    path.write_bytes(data)
    return x, y


def build_base_map(tile_key: str) -> pathlib.Path:
    out_path = MAP_DIR / f"{tile_key}.jpg"
    jobs = [(x, y) for x in range(TILE_N) for y in range(TILE_N)]
    with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
        for i, _ in enumerate(pool.map(lambda p: download_tile(tile_key, *p), jobs), 1):
            if i % 16 == 0:
                print(f"  {tile_key}: {i}/{len(jobs)} tiles", file=sys.stderr)

    canvas = Image.new("RGB", (MAP_SIZE, MAP_SIZE), (18, 22, 28))
    for x, y in jobs:
        img = Image.open(tile_path(tile_key, x, y)).convert("RGB")
        # tile URL row 0 is the south edge; our image is north-up
        canvas.paste(img, (x * TILE_SIZE, (TILE_N - 1 - y) * TILE_SIZE))
    out_path.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_path, "JPEG", quality=88, optimize=True, progressive=True)
    print(f"  saved {out_path.relative_to(ROOT)} ({out_path.stat().st_size // 1024} KiB)")
    return out_path


def main() -> None:
    ASSET_DIR.mkdir(parents=True, exist_ok=True)
    MAP_DIR.mkdir(parents=True, exist_ok=True)
    data = build_markers()
    (ASSET_DIR / "maps.json").write_text(
        json.dumps(data, ensure_ascii=False, indent=1), encoding="utf-8")
    if "--data-only" not in sys.argv:
        for *_rest, tile_key, _types in MAPS:
            build_base_map(tile_key)
    total = sum(len(m["points"]) for m in data["maps"])
    print(f"done: {len(data['maps'])} maps, {total} points")


if __name__ == "__main__":
    main()
