"""Decode map point payloads returned by apiv1.pubg.plus.

The site fetches GET /map/points?map=<Map>&type=<typeKey> and decrypts
`response.data[3]` in the browser:

- base64 -> AES-256-GCM with a key derived from a fixed client string
- plaintext is a raw DEFLATE stream whose decoded text starts with a
  one-character prefix before the JSON body

Marker coordinates are [x, y] in 1/256 map units.  The site converts them
with `u = y / 256`, `v = -x / 256` (north up) when placing them on its map,
so those two values are the normalized [0, 1] positions this project uses.

Usage:
    python -I tools/pubgplus_decode.py capture.json [out.dir]

`capture.json` is a BrowserSkill `debug export` file of the pubg.plus map
page.  For every /map/points response it writes
<out.dir>/<Map>/<typeKey>.json containing [[x, y], ...]; /map/list is
decoded to <out.dir>/types.json.  Default out.dir is data/raw/pubgplus.
"""
from __future__ import annotations

import base64
import hashlib
import json
import pathlib
import sys
import urllib.parse
import zlib

from cryptography.hazmat.primitives.ciphers.aead import AESGCM

ROOT = pathlib.Path(__file__).resolve().parents[1]
DEFAULT_OUT = ROOT / "data" / "raw" / "pubgplus"

# AES key material assembled by the site's vendor-utils bundle.
KEY_MATERIAL = "Bm4is8qQ" + "gJXdocrv" + "obbFR7u2" + "kh66Pu"
AES_KEY = hashlib.sha256(KEY_MATERIAL.encode("utf-8")).digest()


def decode_blob(blob: str) -> object:
    """Decrypt and inflate one base64 payload from the API."""
    altchars = b"-_" if ("-" in blob or "_" in blob) else None
    raw = base64.b64decode(blob, altchars=altchars)
    iv, ciphertext = raw[:12], raw[12:]
    plain = AESGCM(AES_KEY).decrypt(iv, ciphertext, None)
    text = None
    last = None
    for wbits in (-15, 15, 31):
        try:
            text = zlib.decompress(plain, wbits).decode("utf-8")
            break
        except zlib.error as exc:  # try the next container layout
            last = exc
    if text is None:
        raise ValueError(f"cannot inflate payload: {last}")
    if text[:1] not in ("[", "{"):
        text = text[1:]
    return json.loads(text)


def response_data(record: dict) -> object:
    body = record.get("response_body") or {}
    text = body.get("text")
    if not text:
        raise ValueError("response body not captured")
    data = json.loads(text)
    if isinstance(data, dict):
        data = data.get("data")
    return data


def decode_map_list(record: dict) -> tuple[list[dict], dict[str, list[dict]]]:
    """Return (types, per-map type counts) from a /map/list response."""
    data = response_data(record)
    types = [
        {"key": row[0], "name_zh": row[1], "name_en": row[2],
         "name_ko": row[3], "color": row[4], "svg": row[5]}
        for row in data[3]
    ]
    by_map: dict[str, list[dict]] = {}
    for map_key, packed in data[4]:
        entries = []
        for i in range(0, len(packed) - 4, 5):
            idx, count, tag, image, image_size = packed[i:i + 5]
            if not isinstance(idx, int) or not (0 <= idx < len(types)):
                continue
            entries.append({
                "typeKey": types[idx]["key"],
                "count": count,
                "tag": tag,
                "image": image,
                "imageSize": image_size,
            })
        by_map[map_key] = entries
    return types, by_map


def points_from_record(record: dict) -> list[list[float]]:
    data = response_data(record)
    payload = data[3] if isinstance(data, list) else data
    points = decode_blob(payload)
    if points and isinstance(points[0], dict):
        points = [[p.get("x"), p.get("y")] for p in points]
    return points


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    capture = pathlib.Path(sys.argv[1])
    out = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else DEFAULT_OUT
    doc = json.loads(capture.read_text(encoding="utf-8"))

    types = None
    saved = 0
    skipped = 0
    for record in doc.get("requests", []):
        url = record.get("url", "")
        if "apiv1.pubg.plus/map/" not in url or record.get("status") != 200:
            continue
        parsed = urllib.parse.urlparse(url)
        query = urllib.parse.parse_qs(parsed.query)
        try:
            if parsed.path.endswith("/map/list"):
                types, by_map = decode_map_list(record)
                out.mkdir(parents=True, exist_ok=True)
                (out / "types.json").write_text(
                    json.dumps({"types": types, "maps": by_map},
                               ensure_ascii=False, indent=1),
                    encoding="utf-8")
                print(f"map/list: {len(types)} types, {len(by_map)} maps")
                continue
            if not parsed.path.endswith("/map/points"):
                continue
            map_name = query.get("map", [""])[0]
            type_key = query.get("type", [""])[0]
            points = points_from_record(record)
        except Exception as exc:  # noqa: BLE001 - report and continue
            print(f"skip {url}: {exc}", file=sys.stderr)
            skipped += 1
            continue
        target = out / map_name / f"{type_key}.json"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(json.dumps(points), encoding="utf-8")
        print(f"{map_name}/{type_key}: {len(points)} points")
        saved += 1
    print(f"saved {saved} point files, skipped {skipped}")


if __name__ == "__main__":
    main()
