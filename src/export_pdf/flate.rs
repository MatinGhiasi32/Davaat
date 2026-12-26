//! RFC 1950/1951. One final block with a predefined codebook sent in its header.
//! No tree building or match chains; try only the last position in each bucket.
use std::collections::TryReserveError;

// RFC 1951 §3.2.5. Extra bits encode the offset from the base in each range.
const LENGTH: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const DISTANCE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    pending: u32,
    count: usize,
}

impl Bits {
    fn put(&mut self, value: usize, n: usize) {
        debug_assert!(value < 1 << n);
        self.pending |= (value as u32) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.bytes.push(self.pending as u8);
            self.pending >>= 8;
            self.count -= 8;
        }
    }

    fn symbol(&mut self, (code, n): (usize, usize)) {
        self.put(code, n);
    }
}

// Canonical codes in increasing (width, symbol) order, reversed for LSB-first packing.
fn codes<const N: usize>(widths: [u8; N]) -> [(usize, usize); N] {
    let mut result = [(0, 0); N];
    let mut code = 0u16;
    for bits in 1..=13 {
        code <<= 1;
        for (i, &width) in widths.iter().enumerate() {
            if width == bits {
                result[i] = ((code.reverse_bits() >> (16 - bits)) as usize, bits as usize);
                code += 1;
            }
        }
    }
    debug_assert_eq!(code, 1 << 13);
    result
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(4096) {
        // keep both sums within u32 before reducing
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

pub(super) fn smaller(data: &[u8], overhead: usize) -> Result<Option<Vec<u8>>, TryReserveError> {
    if data.len() < 8192 {
        // skip dictionary setup for tiny streams
        return Ok(None);
    }
    // Favor decimal coordinates and short repeats. All byte values remain legal for RGB.
    // 256 symbols at 13 bits, 8 at 9, 4 at 8, 2 at 6, 5 at 5, 10 at 4 and 1 at 3.
    let mut widths = [13u8; 286];
    widths[b'0' as usize..=b'9' as usize].fill(4);
    widths[b'.' as usize] = 5;
    widths[b' ' as usize] = 5;
    widths[b'\n' as usize] = 6;
    widths[b'c' as usize] = 8;
    for c in b"hlm" {
        widths[*c as usize] = 9;
    }
    widths[260..272].copy_from_slice(&[3, 5, 5, 6, 5, 8, 8, 9, 9, 9, 9, 9]);
    widths[285] = 8;
    let mut distances = [5u8; 30];
    distances[..2].fill(4);
    let literal = codes(widths);
    let distance = codes(distances);
    let mut out = Bits::default();
    out.bytes.try_reserve_exact(4096)?;
    out.bytes.extend([0x78, 0x01]); // zlib, 32 KiB window, no dictionary
    out.put(0b101, 3); // final, dynamic Huffman
    out.put(29, 5); // 286 literal/length symbols
    out.put(29, 5); // 30 distance symbols
    out.put(15, 4); // 19 code-length symbols: omit repeat codes 16..18, 4 bits for 0..15
    out.put(0, 9);
    for _ in 0..16 {
        out.put(4, 3);
    }
    for n in widths.into_iter().chain(distances) {
        out.put((n.reverse_bits() >> 4) as usize, 4);
    }
    let mut last = Vec::new();
    last.try_reserve_exact(1 << 14)?;
    last.resize(1 << 14, 0u32);
    let mut end = 0;
    for i in 0..data.len() {
        // Hash six bytes; include skipped positions so repeated numbers remain findable.
        let mut prev = i;
        if let Some(word) = data.get(i..i + 8) {
            let key = u64::from_le_bytes(word.try_into().unwrap()) << 16;
            let slot = (key.wrapping_mul(0x9e3779b97f4a7c15) >> 50) as usize;
            prev = std::mem::replace(&mut last[slot], i as u32) as usize;
        }
        if i < end {
            continue;
        }
        // One token takes at most five bytes; leave room for the end code and checksum.
        let len = out.bytes.len();
        if len + overhead + 12 >= data.len() {
            return Ok(None);
        }
        if out.bytes.capacity() - len < 12 {
            out.bytes.try_reserve_exact(len.min(data.len() - len))?;
        }
        let d = i - prev;
        let mut n = 0;
        if (1..=32768).contains(&d) {
            while n < 258 && i + n < data.len() && data[prev + n] == data[i + n] {
                n += 1;
            }
        }
        if n < 6 {
            out.symbol(literal[data[i] as usize]);
        } else {
            let l = LENGTH.partition_point(|&x| x <= n) - 1;
            let k = DISTANCE.partition_point(|&x| x <= d) - 1;
            out.symbol(literal[257 + l]);
            if n < 258 {
                out.put(n - LENGTH[l], (l / 4).saturating_sub(1));
            }
            out.symbol(distance[k]);
            out.put(d - DISTANCE[k], (k / 2).saturating_sub(1));
            end = i + n;
        }
    }
    out.symbol(literal[256]);
    out.put(0, (8 - out.count) % 8);
    out.bytes.extend(adler32(data).to_be_bytes());
    Ok(Some(out.bytes))
}

// Read our subset only. Decode the lengths from the stream, not the writer's widths.
#[cfg(test)]
pub(super) fn decode(z: &[u8]) -> Vec<u8> {
    assert_eq!(&z[..2], &[0x78, 1]);
    let mut bit = 16;
    let mut read = |n: usize| {
        let word = u32::from_le_bytes(z[bit / 8..][..4].try_into().unwrap());
        let result = (word >> (bit % 8)) as usize & ((1 << n) - 1);
        bit += n;
        result
    };
    assert_eq!((read(3), read(5), read(5), read(4)), (5, 29, 29, 15));
    assert_eq!(read(9), 0);
    for _ in 0..16 {
        assert_eq!(read(3), 4);
    }
    let mut width = || (read(4) as u8).reverse_bits() >> 4;
    let literal = codes::<286>(std::array::from_fn(|_| width()));
    let distance = codes::<30>(std::array::from_fn(|_| width()));
    fn symbol(table: &[(usize, usize)], read: &mut impl FnMut(usize) -> usize) -> usize {
        let mut code = 0;
        for n in 1..=13 {
            code |= read(1) << (n - 1);
            if let Some(i) = table.iter().position(|&entry| entry == (code, n)) {
                return i;
            }
        }
        panic!("invalid code");
    }
    let mut data = Vec::new();
    loop {
        match symbol(&literal, &mut read) {
            256 => break,
            c @ 0..=255 => data.push(c as u8),
            c => {
                let l = c - 257;
                let n = LENGTH[l] + if l == 28 { 0 } else { read((l / 4).saturating_sub(1)) };
                let k = symbol(&distance, &mut read);
                let d = DISTANCE[k] + read((k / 2).saturating_sub(1));
                for _ in 0..n {
                    data.push(data[data.len() - d]);
                }
            }
        }
    }
    assert_eq!(&z[bit.div_ceil(8)..], &adler32(&data).to_be_bytes());
    data
}
