"""Rebuild davaat.ico and davaat.res offline: python3 -IB make.py. Only for the five adjacent SVGs."""
from math import ceil, cos, sin, tau, sqrt
from pathlib import Path
from struct import pack, unpack_from
from xml.etree import ElementTree as ET
import re
import zlib

HERE = Path(__file__).resolve().parent
SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
AA = 16  # each output pixel is the area average of this many samples on each axis


def segments(d, scale):
    """Line or cubic, with exact tangent normals at both ends for strokes."""
    tokens = iter(re.findall(r'[A-Za-z]|[0-9.]+', d))
    def point():
        return complex(float(next(tokens)), float(next(tokens))) * scale
    assert next(tokens) == 'M'
    p = point()
    for op in tokens:
        if op == 'Z':
            return
        if op == 'L':
            q = point()
            n = 1j * (q-p) / abs(q-p)
            yield [p, q], [n, n]
        else:
            assert op == 'C'
            a, b, q = point(), point(), point()
            pts, normals = [], []
            for i in range(129):
                t, s = i/128, 1-i/128
                pts.append(s**3*p + 3*s*s*t*a + 3*s*t*t*b + t**3*q)
                v = s*s*(a-p) + 2*s*t*(b-a) + t*t*(q-b)
                normals.append(1j * v / abs(v))
            yield pts, normals
        p = q


def pixels(size):
    source = size if size <= 32 else 20 if size == 40 else 256
    root = ET.parse(HERE / f'davaat-{source}.svg').getroot()
    assert root.get('viewBox') == f'0 0 {source} {source}'
    tile, ink, pot, lip = root
    assert tile.get('fill') == '#201F1E' and ink.get('fill') == '#75BFFF'
    assert pot.get('stroke') == lip.get('stroke') == '#FFFFFF'
    width = size * AA
    scale = width / source
    radius = float(tile.get('rx')) * scale
    rows = [bytearray(width) for _ in range(width)]
    for y, row in enumerate(rows):
        dy = max(0, radius-min(y+.5, width-y-.5))
        pad = round(radius-sqrt(radius**2-dy**2))
        row[pad:width-pad] = b'\1' * (width-2*pad)

    def fill(poly, colour=3):
        edges = {}
        for p, q in zip(poly, poly[1:]+poly[:1]):
            if p.imag > q.imag:
                p, q = q, p
            for y in range(ceil(p.imag-.5), ceil(q.imag-.5)):
                x = p.real + (q.real-p.real)*(y+.5-p.imag)/(q.imag-p.imag)
                edges.setdefault(y, []).append(ceil(x-.5))
        for y, xs in edges.items():
            xs.sort()
            assert len(xs) % 2 == 0
            for a, b in zip(xs[::2], xs[1::2]):
                rows[y][a:b] = bytes([colour]) * (b-a)

    fill([p for pts, _ in segments(ink.get('d'), scale) for p in pts], 2)
    for stroke in (pot, lip):
        r = float(stroke.get('stroke-width')) * scale / 2
        def disc(p):
            fill([p + r*complex(cos(tau*i/128), sin(tau*i/128)) for i in range(128)])
        last = None
        for pts, normals in segments(stroke.get('d'), scale):
            p, n = pts[0], normals[0]
            if last is None:
                if stroke.get('stroke-linecap') == 'round':
                    disc(p)
            elif abs(last-n) > 1e-8:
                if stroke.get('stroke-linejoin') == 'round':
                    disc(p)
                else:  # square outside corner at the neck
                    assert stroke.get('stroke-linejoin') == 'miter'
                    side = r if (n*last.conjugate()).imag < 0 else -r
                    fill([p, p+last*side, p+(last+n)*side, p+n*side])
            fill([a+b*r for a,b in zip(pts,normals)] + [a-b*r for a,b in zip(pts,normals)][::-1])
            last = normals[-1]
        if stroke.get('stroke-linecap') == 'round':
            disc(pts[-1])

    out = bytearray()
    for y in range(0, width, AA):
        for x in range(0, width, AA):
            block = b''.join(row[x:x+AA] for row in rows[y:y+AA])
            a, b, c = (block.count(i) for i in (1, 2, 3))
            opaque = a+b+c
            # PNG stores straight RGBA. No matte colour enters a partially covered pixel.
            for bg, blue in zip((32,31,30), (117,191,255)):
                out.append((a*bg+b*blue+c*255+opaque//2)//max(1,opaque))
            out.append(round(255*opaque/AA**2))
    return out


def png(w, h, rgba):
    def chunk(t, data):
        return pack('>I', len(data)) + t + data + pack('>I', zlib.crc32(t+data))
    assert len(rgba) == 4*w*h
    rows = b''.join(b'\0'+rgba[i:i+4*w] for i in range(0, len(rgba), 4*w))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b''))


def make():
    directory = bytearray(pack('<HHH', 0, 1, len(SIZES)))
    images = bytearray()
    for n in SIZES:
        image = png(n, n, pixels(n))
        offset = 6 + 16*len(SIZES) + len(images)
        directory.extend(pack('<BBBBHHII', n%256, n%256, 0, 0, 1, 32, len(image), offset))
        images.extend(image)
    return directory + images


def resource(kind, name, raw):
    header = pack('<IIHHHHIHHII', len(raw), 32, 0xffff, kind, 0xffff, name,
                         0, 0x1030 if kind else 0, 0, 0, 0)
    return header + raw + bytes(-len(raw) % 4)


def icon_res(ico):
    # Standard DWORD-aligned .res: null header, RT_ICON images, RT_GROUP_ICON #1.
    out = resource(0, 0, b'')
    group = ico[:6]
    for i in range(unpack_from('<H', ico, 4)[0]):
        start = 6 + 16*i
        length, offset = unpack_from('<II', ico, start+8)
        group += ico[start:start+12] + pack('<H', i+1)
        out += resource(3, i+1, ico[offset:offset+length])
    return out + resource(14, 1, group)


if __name__ == '__main__':
    ico = make()
    (HERE / 'davaat.ico').write_bytes(ico)
    (HERE / 'davaat.res').write_bytes(icon_res(ico))
