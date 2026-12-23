"""Makes assets/fonts/TernBlank.ttf, the font that keeps the place of an emoji free in a line of text.

    python scripts/blank_font.py

Tern draws emoji as pictures or from fonts of its own choice (src/emoji.rs). In a line of text their
place is shaped with this font: whatever an emoji consists of (skin tones, joined people, flags,
newer ones than any font on this computer knows) it takes one place of ADVANCE and draws nothing.
Heights are those of Inter, so a line that begins with an emoji sits exactly like any other.
Which characters exist is read from the built-in Twemoji; blocks that still grow are taken whole.
"""
import struct
from pathlib import Path

FONTS = Path(__file__).resolve().parent.parent / "assets" / "fonts"
UNITS = 2048
ADVANCE = round(1.28 * UNITS)  # emoji.rs draws them 1.2 em wide in it

NOTDEF, WIDE, SIGN, JOINER, TONE, FLAG, COVERED = range(7)
WIDTHS = [ADVANCE, ADVANCE, 0, 0, ADVANCE, ADVANCE, 0]


def tables(data):
    n = struct.unpack(">H", data[4:6])[0]
    rows = (data[12 + 16 * i : 28 + 16 * i] for i in range(n))
    return {r[:4].decode(): data[slice(*(lambda _, o, l: (o, o + l))(*struct.unpack(">III", r[4:])))] for r in rows}


def characters(cmap):
    """Every character a format 4 or 12 table maps."""
    found = set()
    for i in range(struct.unpack(">H", cmap[2:4])[0]):
        at = struct.unpack(">I", cmap[8 + 8 * i : 12 + 8 * i])[0]
        kind = struct.unpack(">H", cmap[at : at + 2])[0]
        if kind == 12:
            for g in range(struct.unpack(">I", cmap[at + 12 : at + 16])[0]):
                first, last, _ = struct.unpack(">III", cmap[at + 16 + 12 * g : at + 28 + 12 * g])
                found.update(range(first, last + 1))
        elif kind == 4:
            n = struct.unpack(">H", cmap[at + 6 : at + 8])[0] // 2
            ends = struct.unpack(f">{n}H", cmap[at + 14 : at + 14 + 2 * n])
            starts = struct.unpack(f">{n}H", cmap[at + 16 + 2 * n : at + 16 + 4 * n])
            for a, z in zip(starts, ends):
                found.update(range(a, z + 1))
    return found - {0xFFFF}


def glyph_of(c):
    if c == 0x200D:
        return JOINER
    if c in (0xFE0E, 0xFE0F, 0x20E3) or 0xE0020 <= c <= 0xE007F:
        return SIGN
    if 0x1F3FB <= c <= 0x1F3FF:
        return TONE
    if 0x1F1E6 <= c <= 0x1F1FF:
        return FLAG
    return WIDE


def cmap(chars):
    groups = b"".join(struct.pack(">III", c, c, glyph_of(c)) for c in sorted(chars))
    sub = struct.pack(">HHIII", 12, 0, 16 + len(groups), 0, len(groups) // 12) + groups
    return struct.pack(">HHHHI", 0, 1, 3, 10, 12) + sub


def coverage(*glyphs):
    return struct.pack(f">HH{len(glyphs)}H", 1, len(glyphs), *sorted(glyphs))


def cover(before, here):
    """In a chain "before, here" makes `here` take no room."""
    b, h = coverage(*before), coverage(here)
    head = 16 + 2  # the fixed part of a chaining context of format 3 with these counts
    return struct.pack(">HHHHHHHHH", 3, 1, head, 1, head + len(b), 0, 1, 0, 1) + b + h


def lookup(kind, subs):
    head = struct.pack(">HHH", kind, 0, len(subs))
    at, offsets = len(head) + 2 * len(subs), b""
    for s in subs:
        offsets += struct.pack(">H", at)
        at += len(s)
    return head + offsets + b"".join(subs)


def gsub():
    everything = range(NOTDEF, COVERED + 1)
    chain = [cover([JOINER], WIDE), cover([JOINER], TONE), cover(everything, TONE), cover([FLAG], FLAG)]
    parts = [WIDE, TONE, FLAG]
    single = struct.pack(">HHH", 2, 6 + 2 * len(parts), len(parts)) + struct.pack(">3H", *[COVERED] * 3) + coverage(*parts)
    lookups = [lookup(6, chain), lookup(1, [single])]
    # Only the first lookup is applied on its own; it calls the second.
    first = 2 + 2 * len(lookups)
    lookup_list = struct.pack(">HHH", 2, first, first + len(lookups[0])) + b"".join(lookups)
    script = struct.pack(">H4sH", 1, b"DFLT", 8) + struct.pack(">HH", 4, 0) + struct.pack(">HHHH", 0, 0xFFFF, 1, 0)
    feature = struct.pack(">H4sH", 1, b"ccmp", 8) + struct.pack(">HHH", 0, 1, 0)
    return struct.pack(">HHHHH", 1, 0, 10, 10 + len(script), 10 + len(script) + len(feature)) + script + feature + lookup_list


def name():
    texts = {1: "Tern Blank", 2: "Regular", 3: "Tern Blank 1", 4: "Tern Blank", 5: "Version 1.0", 6: "TernBlank"}
    rows, heap = b"", b""
    for key, text in texts.items():
        raw = text.encode("utf-16-be")
        rows += struct.pack(">6H", 3, 1, 0x409, key, len(raw), len(heap))
        heap += raw
    return struct.pack(">HHH", 0, len(texts), 6 + len(rows)) + rows + heap


def checksum(data):
    data += b"\0" * (-len(data) % 4)
    return sum(struct.unpack(f">{len(data) // 4}I", data)) & 0xFFFFFFFF


def main():
    inter = tables((FONTS / "Inter-Regular.ttf").read_bytes())
    scale = UNITS / struct.unpack(">H", inter["head"][18:20])[0]
    up, down = (round(v * scale) for v in struct.unpack(">hh", inter["hhea"][4:8]))
    chars = characters(tables((FONTS / "TwemojiMozilla.ttf").read_bytes())["cmap"])
    chars |= {0x200D, 0xFE0E, 0xFE0F, 0x20E3, *range(0xE0020, 0xE0080), *range(0x1F000, 0x1FB00)}
    chars -= {0x20, 0xA0}

    empty = struct.pack(">hhhhhH", 0, 0, 0, 0, 0, 0)  # some readers refuse a glyf table of no length
    n = len(WIDTHS)
    out = {
        "GSUB": gsub(),
        "OS/2": struct.pack(
            ">HhHHH11h10s4I4sHHHhhhHHIIhhHHH",
            4, ADVANCE, 400, 5, 0, *[0] * 11, bytes(10), 0, 1 << 25, 0, 0, b"TERN", 0x40,
            min(chars), 0xFFFF, up, down, 0, up, -down, 1, 0, 0, 0, 0, 0x20, 1,
        ),
        "cmap": cmap(chars),
        "glyf": empty,
        "head": struct.pack(">IIIIHHqqhhhhHHhhh", 0x10000, 0x10000, 0, 0x5F0F3CF5, 0x3, UNITS, 0, 0, 0, 0, 0, 0, 0, 8, 2, 0, 0),
        "hhea": struct.pack(">IhhhHhhhhhh4hhH", 0x10000, up, down, 0, ADVANCE, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, n),
        "hmtx": b"".join(struct.pack(">Hh", w, 0) for w in WIDTHS),
        "loca": struct.pack(f">{n + 1}H", 0, *[len(empty) // 2] * n),
        "maxp": struct.pack(">I14H", 0x10000, n, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        "name": name(),
        "post": struct.pack(">IIhhIIIII", 0x30000, 0, 0, 0, 0, 0, 0, 0, 0),
    }
    at, directory, body = 12 + 16 * len(out), b"", b""
    for tag, data in out.items():
        directory += struct.pack(">4sIII", tag.encode(), checksum(data), at + len(body), len(data))
        if tag == "head":
            head_at = at + len(body)
        body += data + b"\0" * (-len(data) % 4)
    power = len(out).bit_length() - 1
    font = struct.pack(">IHHHH", 0x10000, len(out), 16 << power, power, 16 * (len(out) - (1 << power))) + directory + body
    fix = struct.pack(">I", (0xB1B0AFBA - checksum(font)) & 0xFFFFFFFF)
    font = font[: head_at + 8] + fix + font[head_at + 12 :]
    (FONTS / "TernBlank.ttf").write_bytes(font)
    print(f"TernBlank.ttf: {len(font)} bytes, {len(chars)} characters")


if __name__ == "__main__":
    main()
