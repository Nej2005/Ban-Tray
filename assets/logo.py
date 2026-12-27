"""Draws the name and the BT icons. Run: python assets/logo.py

The letters are blocks on a grid: strokes two cells thick, with corners that step
by one cell.
Pass a folder to write a preview there instead.
"""
import struct
import sys
from io import BytesIO
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).parent
# Capitals are 14 rows tall. Small letters start four rows down.
LETTERS = {
    "B": """
########..
#########.
##.....###
##......##
##......##
##.....###
#########.
#########.
##.....###
##......##
##......##
##.....###
#########.
########..""",
    "T": "\n##########" * 2 + "\n....##...." * 12,
    "a": "\n" * 5 + """..#####...
.#######..
##....###.
.......##.
..#######.
.###...##.
##.....##.
##....###.
.######.##
..####...#""",
    "n": "\n" * 5 + """##.####..
########.
###...###""" + "\n##.....##" * 7,
    "r": "\n" * 5 + "##.###\n######\n###..." + "\n##...." * 7,
    "y": "\n" * 5 + "##.....##\n" * 6 + """###...###
.########
..####.##
.......##
##....###
.#######.
..#####..""",
    "-": "\n" * 9 + "#####\n#####",
}
# The 16 pixel tray icon needs narrower letters.
SMALL = """
................
................
................
.#####..######..
.######.######..
.##..##...##....
.##..##...##....
.#####....##....
.#####....##....
.##..##...##....
.##..##...##....
.######...##....
.#####....##....
................
................
................"""


def cells(art):
    """A picture with one pixel for every cell."""
    rows = art.split("\n")[1:]
    image = Image.new("L", (max(map(len, rows)), len(rows)), 0)
    for y, row in enumerate(rows):
        for x, c in enumerate(row):
            if c == "#":
                image.putpixel((x, y), 255)
    return image


def word(text):
    letters = [cells(LETTERS[c]) for c in text]
    w = sum(i.width for i in letters) + 2 * (len(letters) - 1)
    image, x = Image.new("L", (w, max(i.height for i in letters)), 0), 0
    for i in letters:
        image.paste(i, (x, 0))
        x += i.width + 2
    return image


def grow(image, times):
    return image.resize((image.width * times, image.height * times), Image.NEAREST)


def art_for(size):
    if size == 16:
        return cells(SMALL).crop((1, 3, 14, 13))
    if size == 24:
        return word("BT")
    if size == 256:
        return grow(word("BT"), 9)
    return grow(cells(SMALL).crop((1, 3, 14, 13)), size // 16)


def tile(size, ink, paper):
    """BT on a rounded square."""
    n = 8
    mask = Image.new("L", (size * n, size * n), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [0, 0, size * n - 1, size * n - 1], size * n * 0.2, fill=255
    )
    art = art_for(size)
    corner = ((size - art.width) // 2, (size - art.height) // 2)
    out = Image.new("RGBA", (size, size), (*paper, 255))
    out.paste((*ink, 255), corner, art)
    out.putalpha(mask.resize((size, size), Image.BOX))
    return out


def ico(path, ink, paper, sizes):
    images = []
    for size in sizes:
        data = BytesIO()
        tile(size, ink, paper).save(data, "PNG")
        images.append((size, data.getvalue()))
    offset = 6 + 16 * len(images)
    head, body = struct.pack("<HHH", 0, 1, len(images)), b""
    for size, data in images:
        side = size % 256
        head += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset + len(body))
        body += data
    path.write_bytes(head + body)


def preview(path, black, white):
    sheet = Image.new("RGB", (1180, 380), (120, 120, 120))
    x = 10
    for size in (16, 20, 24, 32, 48, 64):
        for y, colors in ((10, (white, black)), (170, (black, white))):
            icon = tile(size, *colors)
            big = grow(icon, max(1, 144 // size))
            sheet.paste(big, (x, y), big)
            sheet.paste(icon, (x + 40, y + 320 if y < 100 else y + 160), icon)
        x += 150
    big = tile(256, white, black)
    sheet.paste(big, (x, 10), big)
    title = grow(word("Ban-Tray"), 3)
    sheet.paste(white, (x, 290, x + 256, 370))
    sheet.paste(black, (x + 4, 300), title)
    sheet.save(path)


if __name__ == "__main__":
    black, white = (0, 0, 0), (250, 250, 250)
    if len(sys.argv) > 1:
        preview(Path(sys.argv[1]) / "logo-preview.png", black, white)
    else:
        ico(HERE / "ban-tray.ico", white, black, (16, 20, 24, 32, 40, 48, 64, 256))
        ico(HERE / "ban-tray-low.ico", black, white, (16, 20, 24, 32, 40, 48))
        # Width and height, then a byte for each cell that is not 0 where it is filled.
        title = word("Ban-Tray")
        (HERE / "name.cells").write_bytes(bytes(title.size) + title.tobytes())
