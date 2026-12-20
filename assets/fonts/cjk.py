"""Generate Sumi's CJK bitmap subset from GNU Unifont 16.0.04.

From https://unifoundry.com/pub/unifont/unifont-16.0.04/font-builds/
download unifont-16.0.04.hex.gz and run python3 cjk.py in this directory.
The OFL notice combines the upstream OTF copyright and the release's
OFL-1.1.txt. The companion unmodified IBMPlexSansArabic-Regular.ttf
and its OFL notice come from github.com/google/fonts/tree/main/ofl/ibmplexsansarabic
(TTF SHA256 6f611412270a132bbac838da9259d4c68569b4175f3b3b8fa3fa36a30b56dab9).
"""
import gzip
import hashlib
from pathlib import Path

source = Path("unifont-16.0.04.hex.gz").read_bytes()
if hashlib.sha256(source).hexdigest() != "f9c8c7802453f47be02677176aeac2342ee96d354fad7a26cedcce48e68e1d9f":
    raise ValueError("unexpected source")
glyphs = {}
for line in gzip.decompress(source).decode().splitlines():
    code, bitmap = line.split(":")
    glyphs[int(code, 16)] = bytes.fromhex(bitmap)

# Same order as text/cjk.rs. Each glyph contains sixteen big-endian rows.
with Path("cjk.bin").open("wb") as out:
    for start, end in [(0x3000, 0x3100), (0x4E00, 0xA000), (0xAC00, 0xD7A4)]:
        for code in range(start, end):
            bits = glyphs[code]
            if len(bits) == 16:
                bits = b"".join(bytes((0, row)) for row in bits)
            if len(bits) != 32:
                raise ValueError(hex(code))
            out.write(bits)
