#!/usr/bin/env python3
"""Writes the seed files of the fuzz targets: one folder for each target.

Every file is a tiny valid input made here, so the fuzzer starts from the
shapes the readers know. Nothing comes from a game. The class files and the
JARs need javac (8 or later) on the PATH; the MP3 is the first frames of the
audio crate's own test file.

    python3 fuzz/seeds/make.py
"""

import io
import os
import shutil
import struct
import subprocess
import tempfile
import zipfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))


def write(target, name, data):
    folder = os.path.join(HERE, target)
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, name), "wb") as f:
        f.write(data)


# Class files and JARs ----------------------------------------------------

MIDLET_STUB = """
package javax.microedition.midlet;
public abstract class MIDlet {
    protected abstract void startApp();
    protected abstract void pauseApp();
    protected abstract void destroyApp(boolean unconditional);
}
"""

GAME = """
public class Game extends javax.microedition.midlet.MIDlet implements Runnable {
    static final int LIMIT = 40;
    static long ticks = 7L;
    private double speed = 1.5;
    private int[] cells = new int[8];
    private String name = "seed";

    protected void startApp() { new Thread(this).start(); }
    protected void pauseApp() {}
    protected void destroyApp(boolean unconditional) {}

    public void run() {
        int sum = 0;
        for (int i = 0; i < cells.length; i++) {
            sum += cells[i] * i;
        }
        try {
            sum = step(sum, speed);
        } catch (RuntimeException e) {
            sum = -1;
        }
        synchronized (this) {
            ticks += sum;
        }
    }

    static int step(int x, double f) {
        switch (x & 3) {
            case 0: return x + 1;
            case 1: return (int) (x * f);
            case 7: return x >> 2;
            default: return x < LIMIT ? x : LIMIT;
        }
    }
}
"""


def compile_classes():
    work = tempfile.mkdtemp()
    try:
        stub = os.path.join(work, "javax", "microedition", "midlet")
        os.makedirs(stub)
        with open(os.path.join(stub, "MIDlet.java"), "w") as f:
            f.write(MIDLET_STUB)
        with open(os.path.join(work, "Game.java"), "w") as f:
            f.write(GAME)
        out = os.path.join(work, "out")
        subprocess.run(
            ["javac", "--release", "8", "-g:none", "-d", out,
             os.path.join(stub, "MIDlet.java"), os.path.join(work, "Game.java")],
            check=True,
        )
        with open(os.path.join(out, "Game.class"), "rb") as f:
            return f.read()
    finally:
        shutil.rmtree(work)


def jar(entries, method):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", method) as z:
        for name, data in entries:
            info = zipfile.ZipInfo(name, (2008, 1, 1, 0, 0, 0))
            info.compress_type = method
            z.writestr(info, data)
    return buffer.getvalue()


# Images ------------------------------------------------------------------


def png_chunk(kind, body):
    crc = zlib.crc32(kind + body)
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)


def png(width, height, colour, depth, rows, extra=b"", interlace=0):
    ihdr = struct.pack(">IIBBBBB", width, height, depth, colour, 0, 0, interlace)
    raw = b"".join(rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + extra
        + png_chunk(b"IDAT", zlib.compress(raw))
        + png_chunk(b"IEND", b"")
    )


def png_seeds():
    # 4 by 4 RGBA, each row with another filter.
    rows = []
    for y in range(4):
        row = bytes([y % 5])
        for x in range(4):
            row += bytes([x * 60, y * 60, 128, 255 - x * 40])
        rows.append(row)
    write("image", "rgba.png", png(4, 4, 6, 8, rows))
    # 4-bit palette with transparency.
    palette = png_chunk(b"PLTE", bytes([255, 0, 0, 0, 255, 0, 0, 0, 255]))
    trns = png_chunk(b"tRNS", bytes([255, 128, 0]))
    rows = [b"\x00" + bytes([0x01, 0x20]) for _ in range(4)]
    write("image", "palette.png", png(4, 4, 3, 4, rows, palette + trns))
    # 8 by 8 grey, Adam7 interlaced.
    passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
              (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    rows = []
    for x0, y0, dx, dy in passes:
        for y in range(y0, 8, dy):
            rows.append(b"\x00" + bytes((x * 32 + y) & 255 for x in range(x0, 8, dx)))
    write("image", "interlaced.png", png(8, 8, 0, 8, rows, interlace=1))


def gif_codes(pixels, clear):
    """Literal LZW codes of 3 bits, with a clear code before every two
    pixels, so the code width never grows."""
    codes = []
    for i in range(0, len(pixels), 2):
        codes.append(clear)
        codes.extend(pixels[i:i + 2])
    codes.append(clear + 1)
    bits = 0
    count = 0
    out = bytearray()
    for code in codes:
        bits |= code << count
        count += 3
        while count >= 8:
            out.append(bits & 255)
            bits >>= 8
            count -= 8
    if count:
        out.append(bits & 255)
    blocks = b""
    for i in range(0, len(out), 255):
        part = bytes(out[i:i + 255])
        blocks += bytes([len(part)]) + part
    return b"\x02" + blocks + b"\x00"


def gif_seeds():
    colours = bytes([0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 255])
    pixels = [(x + y) % 4 for y in range(4) for x in range(4)]
    control = b"\x21\xf9\x04\x01\x0a\x00\x02\x00"
    image = b"\x2c" + struct.pack("<HHHH", 0, 0, 4, 4) + b"\x00"
    write("image", "global.gif",
          b"GIF89a" + struct.pack("<HH", 4, 4) + b"\xf1\x00\x00" + colours
          + control + image + gif_codes(pixels, 4) + b"\x3b")
    # A local colour table, interlaced, on a screen larger than the frame.
    local = b"\x2c" + struct.pack("<HHHH", 1, 1, 4, 4) + b"\xc1"
    write("image", "local.gif",
          b"GIF87a" + struct.pack("<HH", 6, 6) + b"\x00\x00\x00"
          + local + colours + gif_codes(pixels, 4) + b"\x3b")


def bmp(width, height, bits, pixels, palette=b"", compression=0, masks=b"",
        header=40):
    if header == 12:
        info = struct.pack("<IHHHH", 12, width, height, 1, bits)
    else:
        info = struct.pack("<IiiHHIIiiII", header, width, height, 1, bits,
                           compression, len(pixels), 2835, 2835, 0, 0)
        info += masks
    offset = 14 + len(info) + len(palette)
    size = offset + len(pixels)
    return b"BM" + struct.pack("<IHHI", size, 0, 0, offset) + info + palette + pixels


def bmp_seeds():
    rows = b""
    for y in range(4):
        rows += b"".join(bytes([x * 60, y * 60, 200]) for x in range(4))
    write("image", "rgb24.bmp", bmp(4, 4, 24, rows))
    # 4 bits a pixel, top-down: each row is padded to 4 bytes.
    palette = b"".join(bytes([c, 255 - c, 64, 0]) for c in range(0, 256, 16))
    rows = b"".join(bytes([0x01, 0x23, 0, 0]) for _ in range(4))
    write("image", "palette4.bmp", bmp(4, -4, 4, rows, palette))
    # 32 bits with alpha bit fields.
    masks = struct.pack("<IIII", 0x00FF0000, 0x0000FF00, 0x000000FF, 0xFF000000)
    rows = b"".join(struct.pack("<I", 0x80000000 | (x * 0x102030)) for x in range(16))
    write("image", "alpha32.bmp", bmp(4, 4, 32, rows, compression=6, masks=masks))
    # The 12 byte header of OS/2, 8 bits a pixel.
    palette = b"".join(bytes([c, c, c]) for c in range(256))
    rows = b"".join(bytes([y * 16 + x for x in range(4)]) for y in range(2))
    write("image", "core8.bmp", bmp(4, 2, 8, rows, palette, header=12))


# The DC table of the JPEG standard (Annex K, table K.3), and an AC table of
# two codes: end of block, and one coefficient of size 1.
DC_BITS = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]
DC_VALUES = list(range(12))
AC_BITS = [0, 2] + [0] * 14
AC_VALUES = [0x00, 0x01]


def huffman_codes(bits, values):
    codes = {}
    code = 0
    k = 0
    for length in range(1, 17):
        for _ in range(bits[length - 1]):
            codes[values[k]] = (code, length)
            code += 1
            k += 1
        code <<= 1
    return codes


class BitOut:
    def __init__(self):
        self.out = bytearray()
        self.acc = 0
        self.count = 0

    def put(self, value, length):
        for i in range(length - 1, -1, -1):
            self.acc = (self.acc << 1) | ((value >> i) & 1)
            self.count += 1
            if self.count == 8:
                self.out.append(self.acc)
                if self.acc == 0xFF:
                    self.out.append(0)
                self.acc = 0
                self.count = 0

    def finish(self):
        while self.count:
            self.put(1, 1)
        return bytes(self.out)


def jpeg(width, height, components, blocks):
    """A baseline JPEG of flat 8 by 8 blocks: `components` are (id, h, v),
    `blocks` lists for each MCU the DC value of each of its blocks, in
    order. Every block ends at once, after its DC."""
    dc = huffman_codes(DC_BITS, DC_VALUES)
    ac = huffman_codes(AC_BITS, AC_VALUES)

    def segment(marker, body):
        return bytes([0xFF, marker]) + struct.pack(">H", len(body) + 2) + body

    dqt = segment(0xDB, b"\x00" + bytes([16] * 64))
    sof = struct.pack(">BHHB", 8, height, width, len(components))
    for ident, h, v in components:
        sof += bytes([ident, (h << 4) | v, 0])
    sof = segment(0xC0, sof)
    dht = segment(0xC4, b"\x00" + bytes(DC_BITS) + bytes(DC_VALUES)
                  + b"\x10" + bytes(AC_BITS) + bytes(AC_VALUES))
    sos = bytes([len(components)])
    for ident, _, _ in components:
        sos += bytes([ident, 0x00])
    sos = segment(0xDA, sos + b"\x00\x3f\x00")
    bits = BitOut()
    previous = [0] * len(components)
    for mcu in blocks:
        for c, value in mcu:
            diff = value - previous[c]
            previous[c] = value
            size = abs(diff).bit_length()
            code, length = dc[size]
            bits.put(code, length)
            if size:
                bits.put(diff if diff >= 0 else diff + (1 << size) - 1, size)
            code, length = ac[0x00]
            bits.put(code, length)
    app0 = segment(0xE0, b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00")
    return (b"\xff\xd8" + app0 + dqt + sof + dht + sos + bits.finish()
            + b"\xff\xd9")


def jpeg_seeds():
    # 16 by 16 grey: four blocks.
    grey = [[(0, -39)], [(0, -14)], [(0, 11)], [(0, 36)]]
    write("image", "grey.jpg", jpeg(16, 16, [(1, 1, 1)], grey))
    # 16 by 16 colour, 4:2:0: four Y blocks, then Cb and Cr, in one MCU.
    mcu = [(0, -30), (0, -10), (0, 10), (0, 30), (1, 20), (2, -20)]
    write("image", "colour.jpg",
          jpeg(16, 16, [(1, 2, 2), (2, 1, 1), (3, 1, 1)], [mcu]))


# Sounds ------------------------------------------------------------------
# The first byte of a sound seed picks the format: 0 WAV, 1 MIDI, 2 AMR,
# 3 MP3, 4 tone sequence, 5 Nokia ringing tone, 6 the data's signature.


def wav(tag, channels, rate, bits, data, extra=b"", block=None):
    block = block or channels * bits // 8
    fmt = struct.pack("<HHIIHH", tag, channels, rate, rate * block, block, bits)
    if extra:
        fmt += struct.pack("<H", len(extra)) + extra
    body = (b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt
            + b"data" + struct.pack("<I", len(data)) + data)
    return b"RIFF" + struct.pack("<I", len(body)) + body


def wav_seeds():
    samples = b"".join(struct.pack("<h", (i * 997) % 20000 - 10000) for i in range(64))
    write("sound", "pcm16.wav", b"\x00" + wav(1, 1, 8000, 16, samples))
    write("sound", "pcm8-stereo.wav", b"\x00" + wav(1, 2, 11025, 8, bytes(range(0, 256, 4))))
    write("sound", "mulaw.wav", b"\x00" + wav(7, 1, 8000, 8, bytes(range(32, 96))))
    # IMA ADPCM: one block of a 4 byte header and 28 bytes, 57 samples.
    block = struct.pack("<hBB", 0, 10, 0) + bytes(range(28))
    write("sound", "ima.wav",
          b"\x00" + wav(0x11, 1, 8000, 4, block, struct.pack("<H", 57), 32))
    # Microsoft ADPCM with the seven usual coefficient pairs.
    pairs = [(256, 0), (512, -256), (0, 0), (192, 64), (240, 0), (460, -208), (392, -232)]
    extra = struct.pack("<HH", 32, len(pairs)) + b"".join(struct.pack("<hh", *p) for p in pairs)
    block = struct.pack("<Bhhh", 1, 16, 100, 50) + bytes(range(0, 250, 10))
    write("sound", "msadpcm.wav", b"\x00" + wav(2, 1, 8000, 4, block, extra, len(block)))
    write("sound", "sniffed.wav", b"\x06" + wav(1, 1, 8000, 16, samples[:32]))


def vlq(n):
    out = [n & 0x7F]
    n >>= 7
    while n:
        out.insert(0, 0x80 | (n & 0x7F))
        n >>= 7
    return bytes(out)


def smf(format_, division, tracks):
    out = b"MThd" + struct.pack(">IHHH", 6, format_, len(tracks), division)
    for track in tracks:
        out += b"MTrk" + struct.pack(">I", len(track)) + track
    return out


def midi_seeds():
    end = b"\x00\xff\x2f\x00"
    tempo = b"\x00\xff\x51\x03\x07\xa1\x20"
    song = (tempo
            + b"\x00\xc0\x05"                   # program change
            + b"\x00\xb0\x07\x64"               # channel volume
            + b"\x00\x90\x45\x60"               # A4 on
            + vlq(48) + b"\x80\x45\x40"         # A4 off
            + b"\x00\x99\x24\x70"               # a drum
            + vlq(24) + b"\xe0\x00\x50"         # pitch bend
            + b"\x00\x90\x48\x50" + vlq(96) + b"\x48\x00"  # running status
            + b"\x00\xf0\x05\x7e\x7f\x09\x01\xf7"          # GM on
            + end)
    write("sound", "format0.mid", b"\x01" + smf(0, 96, [song]))
    melody = b"\x00\x91\x3c\x64" + vlq(192) + b"\x81\x3c\x00" + end
    write("sound", "format1.mid", b"\x01" + smf(1, 192, [tempo + end, melody]))
    plain = smf(0, 96, [song])
    data = b"data" + struct.pack("<I", len(plain)) + plain
    rmid = b"RIFF" + struct.pack("<I", 4 + len(data)) + b"RMID" + data
    write("sound", "rmid.mid", b"\x06" + rmid)


def amr_seed():
    # One frame of each mode, 4.75 to 12.2 kbit/s, and a NO_DATA frame.
    sizes = [12, 13, 15, 17, 19, 20, 26, 31]
    frames = b""
    for mode, size in enumerate(sizes):
        frames += bytes([(mode << 3) | 0x04]) + bytes((i * 37 + mode) & 255 for i in range(size))
    frames += b"\x7c"
    write("sound", "modes.amr", b"\x02#!AMR\n" + frames)


def mp3_seed():
    with open(os.path.join(ROOT, "crates", "fastemu-audio", "tests", "data",
                           "sine-440hz-1s.mp3"), "rb") as f:
        data = f.read()
    write("sound", "sine.mp3", b"\x03" + data[:1200])


def tone_seed():
    # VERSION 1, TEMPO 30, RESOLUTION 64, a block played twice, a volume,
    # a repeated note and a silence.
    seq = [-2, 1, -3, 30, -4, 64, -5, 0, 69, 16, 71, 8, -6, 0,
           -7, 0, -8, 80, -9, 3, 72, 4, -1, 16, -7, 0]
    write("sound", "sequence.tone", b"\x04" + bytes(b & 255 for b in seq))


class BitWriter:
    def __init__(self):
        self.bytes = bytearray()
        self.bits = 0

    def put(self, value, count):
        for i in range(count - 1, -1, -1):
            if self.bits % 8 == 0:
                self.bytes.append(0)
            self.bytes[-1] |= ((value >> i) & 1) << (7 - self.bits % 8)
            self.bits += 1

    def align(self):
        self.bits = (self.bits + 7) // 8 * 8


def ringtone_seed():
    w = BitWriter()
    w.put(2, 8)
    w.put(0b0100101, 7)          # ringing tone programming
    w.align()
    w.put(0b0011101, 7)          # sound
    w.put(0b001, 3)              # basic song
    title = b"Seed"
    w.put(len(title), 4)
    for byte in title:
        w.put(byte, 8)
    w.put(1, 8)                  # one pattern
    w.put(0, 3)                  # pattern header
    w.put(0, 2)                  # pattern A
    w.put(1, 4)                  # loop once more
    w.put(5, 8)                  # five instructions
    w.put(0b100, 3)              # tempo
    w.put(12, 5)
    w.put(0b011, 3)              # style
    w.put(1, 2)
    w.put(0b010, 3)              # scale
    w.put(2, 2)
    for value, duration, dots in [(10, 2, 0), (0, 3, 1)]:
        w.put(0b001, 3)
        w.put(value, 4)
        w.put(duration, 3)
        w.put(dots, 2)
    write("sound", "ringing.tone", b"\x05" + bytes(w.bytes))


# Record stores -----------------------------------------------------------


def store(name, records, next_id):
    units = name.encode("utf-16-le")
    header = (b"FERS" + struct.pack("<HHiiqIH", 1, 1, next_id, 3, 1700000000000,
                                    len(records), len(name)) + units)
    out = header + struct.pack("<I", zlib.crc32(header))
    for ident, data in records:
        record = struct.pack("<iI", ident, len(data)) + data
        out += record + struct.pack("<I", zlib.crc32(record))
    # The target's first byte is the length of the name it opens the file as.
    return bytes([len(name)]) + units + out


def main():
    for target in ["class_file", "jar", "jad", "image", "sound", "record_store"]:
        shutil.rmtree(os.path.join(HERE, target), ignore_errors=True)

    game = compile_classes()
    write("class_file", "Game.class", game)

    manifest = (b"Manifest-Version: 1.0\r\n"
                b"MIDlet-Name: Seed\r\n"
                b"MIDlet-Vendor: FastEmu\r\n"
                b"MIDlet-Version: 1.0\r\n"
                b"MIDlet-1: Seed, /icon.png, Game\r\n"
                b"MIDlet-Icon: /icon.png\r\n"
                b"MIDlet-Description: A suite made for the fuzzer, with a long line\r\n"
                b"  that continues\r\n"
                b"MicroEdition-Profile: MIDP-2.0\r\n"
                b"Nokia-MIDlet-Original-Display-Size: 176,208\r\n")
    icon = png(2, 2, 2, 8, [b"\x00" + bytes(6), b"\x00" + bytes(6)])
    write("jar", "deflated.jar", jar(
        [("META-INF/MANIFEST.MF", manifest), ("Game.class", game), ("icon.png", icon),
         ("res/level.dat", bytes(range(64)))], zipfile.ZIP_DEFLATED))
    # No MIDlet-1: the reader searches the classes for a MIDlet.
    write("jar", "stored.jar", jar(
        [("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nMIDlet-Name: Stored\n"),
         ("Game.class", game)], zipfile.ZIP_STORED))

    write("jad", "game.jad",
          b"MIDlet-Name: Seed\r\nMIDlet-Vendor: FastEmu\r\nMIDlet-Version: 1.0\r\n"
          b"MIDlet-Jar-URL: games/seed.jar\r\nMIDlet-Jar-Size: 1024\r\n"
          b"MIDlet-1: Seed, /icon.png, Game\r\nMIDlet-2: Other,, com.example.Other\r\n")
    write("jad", "manifest.mf",
          b"\xef\xbb\xbfManifest-Version: 1.0\nMIDlet-1: Seed,\n  /icon.png, Game\n"
          b"MIDlet-3: Gap, , Gap\nMIDlet-Jar-URL: file:///C:/x/../seed.jar?a#b\n")

    png_seeds()
    gif_seeds()
    bmp_seeds()
    jpeg_seeds()

    wav_seeds()
    midi_seeds()
    amr_seed()
    mp3_seed()
    tone_seed()
    ringtone_seed()

    write("record_store", "save.rms",
          store("save", [(1, b"level=3"), (2, b""), (4, bytes(range(40)))], 5))
    write("record_store", "unicode.rms", store("\u00e9t\u00e9 \u4e16", [(1, b"x")], 2))


if __name__ == "__main__":
    main()
