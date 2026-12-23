//! CCITT Group 3 / Group 4 facsimile decoder (ITU-T T.4 and T.6), as used by
//! the PDF `CCITTFaxDecode` filter (ISO 32000-1 §7.4.6).
//!
//! Supported:
//! * K < 0  — pure two-dimensional coding (T.6, "Group 4", MMR);
//! * K = 0  — pure one-dimensional coding (T.4 Modified Huffman);
//! * K > 0  — mixed 1-D / 2-D coding (T.4 Modified READ), with tag bits;
//! * EOL codes with arbitrary fill bits, RTC / EOFB detection;
//! * `EncodedByteAlign`: for K < 0 every coded row starts on a byte boundary;
//!   for K >= 0 fill bits are expected *before* the EOL so that the EOL ends
//!   on a byte boundary (or, without EOLs, each row starts on a byte boundary);
//! * terminating, make-up and extended make-up codes (1792..2560);
//! * pass / horizontal / vertical modes and the uncompressed-mode extension;
//! * damaged-row recovery (`DamagedRowsBeforeError`) when EOLs are present.
//!
//! The decoder is table driven (9-bit primary tables with small secondary
//! tables for long codes), keeps the reference and coding lines as arrays of
//! changing-element positions that are reused between rows, and paints runs
//! into the packed output with byte-wide fills.

use std::fmt;

/// Error raised while decoding CCITT fax data.
#[derive(Debug, Clone)]
pub struct CcittError(pub String);

impl fmt::Display for CcittError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CCITTFaxDecode: {}", self.0)
    }
}

impl std::error::Error for CcittError {}

/// Decode parameters (the `DecodeParms` dictionary of a `CCITTFaxDecode` filter).
#[derive(Debug, Clone)]
pub struct CcittParams {
    /// < 0 pure 2-D (G4), 0 pure 1-D (G3 MH), > 0 mixed (G3 2-D, MR).
    pub k: i32,
    /// EOL bit patterns are required (they are always accepted).
    pub end_of_line: bool,
    /// Encoded rows are byte aligned (see the module documentation).
    pub encoded_byte_align: bool,
    /// Width of the image in pixels (default 1728).
    pub columns: u32,
    /// Height of the image in rows; 0 = unknown, decode until the data or the
    /// EOFB / RTC pattern ends.
    pub rows: u32,
    /// The data is terminated by EOFB / RTC (default true).
    pub end_of_block: bool,
    /// Black pixels are 1 bits (default false: black = 0, white = 1).
    pub black_is_1: bool,
    /// Number of damaged rows tolerated before an error (K >= 0 with EOLs).
    pub damaged_rows_before_error: u32,
}

impl Default for CcittParams {
    fn default() -> Self {
        CcittParams {
            k: 0,
            end_of_line: false,
            encoded_byte_align: false,
            columns: 1728,
            rows: 0,
            end_of_block: true,
            black_is_1: false,
            damaged_rows_before_error: 0,
        }
    }
}

/// Largest accepted `Columns` value.
const MAX_COLUMNS: u32 = 1 << 24;
/// Upper bound on the decoded output size (decompression-bomb guard).
const MAX_OUTPUT_BYTES: usize = 1 << 30;

/// Decodes CCITT fax data.
///
/// Output: packed 1-bit rows, MSB first, stride = `(columns + 7) / 8`, rows
/// concatenated; padding bits at the end of each row are 0. With
/// `black_is_1 == false` black pixels are 0 bits (white = 1); with `true`
/// black pixels are 1 bits.
///
/// The decoder is tolerant: on corrupt or truncated data it returns the rows
/// decoded so far (plus the partially decoded row, the undecoded part painted
/// white) together with `Some(error)`. It never panics.
pub fn decode(data: &[u8], p: &CcittParams) -> (Vec<u8>, Option<CcittError>) {
    let mut out = Vec::new();
    let err = decode_into(&mut Decoder::new(data, p), p, &mut out).err();
    (out, err)
}

/// Like [`decode`] for Group 4 data that something else follows: also says
/// how many bytes the rows took, with the end of the block if it is there.
pub fn decode_used(data: &[u8], p: &CcittParams) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut d = Decoder::new(data, p);
    if decode_into(&mut d, p, &mut out).is_err() {
        return (out, data.len());
    }
    d.br.refill();
    if d.br.peek(24) == 0x00_1001 {
        d.br.consume(24);
    }
    (out, (d.br.pos - d.br.nbits as usize / 8).min(data.len()))
}

// ---------------------------------------------------------------------------
// Code tables
// ---------------------------------------------------------------------------

/// White terminating codes, run lengths 0..=63 (T.4 Table 2).
const WHITE_TERM: [&str; 64] = [
    "00110101", "000111", "0111", "1000", "1011", "1100", "1110", "1111", //
    "10011", "10100", "00111", "01000", "001000", "000011", "110100", "110101", //
    "101010", "101011", "0100111", "0001100", "0001000", "0010111", "0000011", "0000100", //
    "0101000", "0101011", "0010011", "0100100", "0011000", "00000010", "00000011", "00011010", //
    "00011011", "00010010", "00010011", "00010100", "00010101", "00010110", "00010111", "00101000", //
    "00101001", "00101010", "00101011", "00101100", "00101101", "00000100", "00000101", "00001010", //
    "00001011", "01010010", "01010011", "01010100", "01010101", "00100100", "00100101", "01011000", //
    "01011001", "01011010", "01011011", "01001010", "01001011", "00110010", "00110011", "00110100", //
];

/// White make-up codes, run lengths 64, 128, ..., 1728 (T.4 Table 3).
const WHITE_MAKEUP: [&str; 27] = [
    "11011", "10010", "010111", "0110111", "00110110", "00110111", "01100100", "01100101", //
    "01101000", "01100111", "011001100", "011001101", "011010010", "011010011", "011010100", //
    "011010101", "011010110", "011010111", "011011000", "011011001", "011011010", "011011011", //
    "010011000", "010011001", "010011010", "011000", "010011011", //
];

/// Black terminating codes, run lengths 0..=63 (T.4 Table 2).
const BLACK_TERM: [&str; 64] = [
    "0000110111", "010", "11", "10", "011", "0011", "0010", "00011", //
    "000101", "000100", "0000100", "0000101", "0000111", "00000100", "00000111", "000011000", //
    "0000010111", "0000011000", "0000001000", "00001100111", "00001101000", "00001101100", //
    "00000110111", "00000101000", "00000010111", "00000011000", "000011001010", "000011001011", //
    "000011001100", "000011001101", "000001101000", "000001101001", "000001101010", //
    "000001101011", "000011010010", "000011010011", "000011010100", "000011010101", //
    "000011010110", "000011010111", "000001101100", "000001101101", "000011011010", //
    "000011011011", "000001010100", "000001010101", "000001010110", "000001010111", //
    "000001100100", "000001100101", "000001010010", "000001010011", "000000100100", //
    "000000110111", "000000111000", "000000100111", "000000101000", "000001011000", //
    "000001011001", "000000101011", "000000101100", "000001011010", "000001100110", //
    "000001100111", //
];

/// Black make-up codes, run lengths 64, 128, ..., 1728 (T.4 Table 3).
const BLACK_MAKEUP: [&str; 27] = [
    "0000001111", "000011001000", "000011001001", "000001011011", "000000110011", //
    "000000110100", "000000110101", "0000001101100", "0000001101101", "0000001001010", //
    "0000001001011", "0000001001100", "0000001001101", "0000001110010", "0000001110011", //
    "0000001110100", "0000001110101", "0000001110110", "0000001110111", "0000001010010", //
    "0000001010011", "0000001010100", "0000001010101", "0000001011010", "0000001011011", //
    "0000001100100", "0000001100101", //
];

/// Extended make-up codes shared by both colours, 1792, 1856, ..., 2560.
const EXT_MAKEUP: [&str; 13] = [
    "00000001000", "00000001100", "00000001101", "000000010010", "000000010011", //
    "000000010100", "000000010101", "000000010110", "000000010111", "000000011100", //
    "000000011101", "000000011110", "000000011111", //
];

/// End-of-line code.
const EOL_CODE: &str = "000000000001";

// Entry layout for the run-length tables: value (bits 0..16), code length
// (bits 16..24), kind (bits 24..32). Kind 0 (an all-zero entry) is an
// invalid code.
const K_TERM: u32 = 1;
const K_MAKEUP: u32 = 2;
/// Primary table only: the code is longer than the primary window.
const K_LONG: u32 = 3;
/// EOL code (or a run of >= 12 zero bits): never consumed by the run decoder.
const K_EOL: u32 = 4;
/// One-dimensional extension code `000000001xxx`; value = xxx.
const K_EXT: u32 = 5;

const PRIMARY_BITS: u32 = 9;
const WHITE_WINDOW: u32 = 12;
const BLACK_WINDOW: u32 = 13;

const fn ent(kind: u32, len: u32, val: u32) -> u32 {
    (kind << 24) | (len << 16) | val
}

const fn parse_code(s: &str) -> (u32, u32) {
    let b = s.as_bytes();
    let mut v = 0u32;
    let mut i = 0;
    while i < b.len() {
        v = (v << 1) | (b[i] - b'0') as u32;
        i += 1;
    }
    (v, b.len() as u32)
}

/// Stores `e` at every index of a `window`-bit table (only the low
/// `table.len()` indices are kept) whose top bits equal `code`.
const fn place(table: &mut [u32], window: u32, code: u32, len: u32, e: u32) {
    let shift = window - len;
    let mask = (table.len() - 1) as u32;
    let base = (code << shift) & mask;
    let count = 1u32 << shift;
    let mut i = 0;
    while i < count {
        let idx = (base + i) as usize;
        // A conflict means the code set is not prefix free: compile error.
        if table[idx] != 0 && table[idx] != e {
            panic!("conflicting CCITT codes");
        }
        table[idx] = e;
        i += 1;
    }
}

/// Adds one code to a colour's primary table, or to its secondary table
/// (marking the primary prefix as `K_LONG`) when it is longer than 9 bits.
const fn add_code(
    primary: &mut [u32],
    secondary: &mut [u32],
    window: u32,
    s: &str,
    kind: u32,
    val: u32,
) {
    let (code, len) = parse_code(s);
    if len <= PRIMARY_BITS {
        place(primary, PRIMARY_BITS, code, len, ent(kind, len, val));
    } else {
        let prefix = (code >> (len - PRIMARY_BITS)) as usize;
        if primary[prefix] != 0 && primary[prefix] >> 24 != K_LONG {
            panic!("conflicting CCITT codes");
        }
        primary[prefix] = ent(K_LONG, 0, 0);
        place(secondary, window, code, len, ent(kind, len, val));
    }
}

const fn build_tables<const S: usize>(
    term: &[&str; 64],
    makeup: &[&str; 27],
    window: u32,
) -> ([u32; 1 << PRIMARY_BITS], [u32; S]) {
    let mut p = [0u32; 1 << PRIMARY_BITS];
    let mut s = [0u32; S];
    let mut i = 0;
    while i < 64 {
        add_code(&mut p, &mut s, window, term[i], K_TERM, i as u32);
        i += 1;
    }
    i = 0;
    while i < 27 {
        add_code(&mut p, &mut s, window, makeup[i], K_MAKEUP, 64 * (i as u32 + 1));
        i += 1;
    }
    i = 0;
    while i < 13 {
        add_code(&mut p, &mut s, window, EXT_MAKEUP[i], K_MAKEUP, 1792 + 64 * i as u32);
        i += 1;
    }
    add_code(&mut p, &mut s, window, EOL_CODE, K_EOL, 0);
    // 1-D extension codes 000000001xxx.
    i = 0;
    while i < 8 {
        let code = 0b1000 | i as u32;
        let shift = window - 12;
        p[1] = ent(K_LONG, 0, 0);
        let e = ent(K_EXT, 12, i as u32);
        let mask = (S - 1) as u32;
        let mut j = 0;
        while j < (1u32 << shift) {
            s[(((code << shift) & mask) + j) as usize] = e;
            j += 1;
        }
        i += 1;
    }
    // Twelve (or more) zero bits: EOL with fill bits, or garbage.
    p[0] = ent(K_LONG, 0, 0);
    let zero_span = 1usize << (window - 12);
    i = 0;
    while i < zero_span {
        s[i] = ent(K_EOL, 0, 0);
        i += 1;
    }
    (p, s)
}

const WHITE_TABLES: ([u32; 512], [u32; 32]) = build_tables::<32>(&WHITE_TERM, &WHITE_MAKEUP, WHITE_WINDOW);
const BLACK_TABLES: ([u32; 512], [u32; 512]) = build_tables::<512>(&BLACK_TERM, &BLACK_MAKEUP, BLACK_WINDOW);
static WHITE1: [u32; 512] = WHITE_TABLES.0;
static WHITE2: [u32; 32] = WHITE_TABLES.1;
static BLACK1: [u32; 512] = BLACK_TABLES.0;
static BLACK2: [u32; 512] = BLACK_TABLES.1;

// Two-dimensional mode codes (T.4 Table 4), looked up with a 7-bit window.
// Entry: kind | (len << 8). Kinds 0..=6 are vertical modes with offset kind-3.
const M_PASS: u16 = 7;
const M_HORIZ: u16 = 8;
const M_EXT: u16 = 9;
const M_EOL: u16 = 10;

const fn build_modes() -> [u16; 128] {
    let mut t = [0u16; 128];
    let codes: [(&str, u16); 11] = [
        ("1", 3),
        ("011", 4),
        ("000011", 5),
        ("0000011", 6),
        ("010", 2),
        ("000010", 1),
        ("0000010", 0),
        ("0001", M_PASS),
        ("001", M_HORIZ),
        ("0000001", M_EXT),
        ("0000000", M_EOL),
    ];
    let mut i = 0;
    while i < codes.len() {
        let (code, len) = parse_code(codes[i].0);
        let shift = 7 - len;
        let mut j = 0;
        while j < (1u32 << shift) {
            t[((code << shift) + j) as usize] = codes[i].1 | ((len as u16) << 8);
            j += 1;
        }
        i += 1;
    }
    t
}

static MODES: [u16; 128] = build_modes();

// ---------------------------------------------------------------------------
// Bit reader
// ---------------------------------------------------------------------------

/// MSB-first bit reader. Reading past the end yields zero bits; the caller
/// detects the overrun through [`BitReader::bit_pos`].
struct BitReader<'a> {
    data: &'a [u8],
    /// Bytes loaded into `buf` (virtual zero bytes past the end included).
    pos: usize,
    /// Bit buffer, next bit in the MSB.
    buf: u64,
    /// Valid bits in `buf`.
    nbits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut r = BitReader { data, pos: 0, buf: 0, nbits: 0 };
        r.refill();
        r
    }

    /// Guarantees at least 32 valid bits.
    #[inline(always)]
    fn refill(&mut self) {
        if self.nbits < 32 {
            if let Some(chunk) = self.data.get(self.pos..self.pos + 8) {
                let mut b = [0u8; 8];
                b.copy_from_slice(chunk);
                // Bits beyond the counted bytes are re-ORed with identical
                // values on the next refill, so they are harmless.
                self.buf |= u64::from_be_bytes(b) >> self.nbits;
                let bytes = (63 - self.nbits) >> 3;
                self.pos += bytes as usize;
                self.nbits += bytes << 3;
            } else {
                self.refill_slow();
            }
        }
    }

    #[inline(never)]
    fn refill_slow(&mut self) {
        while self.nbits <= 56 {
            let b = self.data.get(self.pos).copied().unwrap_or(0);
            self.buf |= (b as u64) << (56 - self.nbits);
            self.pos += 1;
            self.nbits += 8;
        }
    }

    /// Next `n` bits (1..=32); requires a preceding `refill`.
    #[inline(always)]
    fn peek(&self, n: u32) -> usize {
        (self.buf >> (64 - n)) as usize
    }

    /// Drops `n` bits (n <= 32); requires a preceding `refill`.
    #[inline(always)]
    fn consume(&mut self, n: u32) {
        self.buf <<= n;
        self.nbits -= n;
    }

    #[inline]
    fn read_bit(&mut self) -> u32 {
        self.refill();
        let b = (self.buf >> 63) as u32;
        self.consume(1);
        b
    }

    /// Skips to the next byte boundary.
    #[inline]
    fn align(&mut self) {
        let k = self.nbits & 7;
        self.buf <<= k;
        self.nbits -= k;
    }

    #[inline]
    fn bit_pos(&self) -> usize {
        self.pos * 8 - self.nbits as usize
    }

    #[inline]
    fn remaining(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.bit_pos())
    }

    fn overrun(&self) -> bool {
        self.bit_pos() > self.data.len() * 8
    }

    /// True when no 1 bit is left in the data.
    fn rest_is_zero(&mut self) -> bool {
        self.refill();
        let rem = self.remaining();
        rem == 0 || (rem <= 32 && (self.buf.leading_zeros() as usize) >= rem)
    }
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fail {
    /// Invalid code word.
    Invalid,
    /// EOL (or a long zero run) where row data was expected; not consumed.
    Eol,
    /// The 1-D uncompressed-mode extension code was read (internal).
    Uncompressed,
    /// Unsupported extension code.
    Extension,
}

impl Fail {
    fn message(self) -> &'static str {
        match self {
            Fail::Invalid => "invalid code",
            Fail::Eol => "unexpected EOL inside a row",
            Fail::Uncompressed | Fail::Extension => "unsupported extension code",
        }
    }
}

enum EolScan {
    Found,
    NotFound,
    End,
}

/// Appends changing element `p` to the coding line. A change at the position
/// of the previous change cancels it (zero-length run).
macro_rules! push_change {
    ($cur:expr, $n:expr, $p:expr) => {{
        let p: i32 = $p;
        if $n > 0 && $cur[$n - 1] >= p {
            $n -= 1;
        } else {
            $cur[$n] = p;
            $n += 1;
        }
    }};
}

/// Reads one run length (make-up codes followed by a terminating code).
#[inline(always)]
fn read_run(br: &mut BitReader, black: bool) -> Result<i32, Fail> {
    let mut total: i32 = 0;
    loop {
        br.refill();
        let e = if !black {
            let e = WHITE1[br.peek(PRIMARY_BITS)];
            if e >> 24 == K_LONG {
                WHITE2[br.peek(WHITE_WINDOW) & 31]
            } else {
                e
            }
        } else {
            let e = BLACK1[br.peek(PRIMARY_BITS)];
            if e >> 24 == K_LONG {
                BLACK2[br.peek(BLACK_WINDOW) & 511]
            } else {
                e
            }
        };
        let kind = e >> 24;
        let len = (e >> 16) & 0xFF;
        let val = (e & 0xFFFF) as i32;
        if kind == K_TERM {
            br.consume(len);
            return Ok(total + val);
        } else if kind == K_MAKEUP {
            br.consume(len);
            total += val;
            if total > (1 << 24) {
                return Err(Fail::Invalid);
            }
        } else if kind == K_EOL {
            return Err(Fail::Eol);
        } else if kind == K_EXT {
            if total == 0 && val == 7 {
                br.consume(len);
                return Err(Fail::Uncompressed);
            }
            return Err(Fail::Extension);
        } else {
            return Err(Fail::Invalid);
        }
    }
}

/// Decodes uncompressed-mode data (T.4 §4.6) starting at pixel `*pos` whose
/// current colour is `*color`, up to and including the exit code.
fn uncompressed(
    br: &mut BitReader,
    cur: &mut [i32],
    n: &mut usize,
    cols: i32,
    pos: &mut i32,
    color: &mut usize,
) -> Result<(), Fail> {
    let mut p = *pos;
    let mut c = *color;
    let mut nn = *n;
    // Emits `w` pixels of colour `col`.
    macro_rules! pixels {
        ($col:expr, $w:expr) => {{
            let w: i32 = $w;
            if w > 0 {
                if c != $col {
                    if p < cols {
                        push_change!(cur, nn, p);
                    }
                    c = $col;
                }
                p = (p + w).min(cols);
            }
        }};
    }
    let res = loop {
        br.refill();
        let lz = br.buf.leading_zeros();
        if lz > 10 {
            break Err(Fail::Invalid);
        }
        br.consume(lz + 1);
        match lz {
            0..=4 => {
                pixels!(0, lz as i32);
                pixels!(1, 1);
            }
            5 => pixels!(0, 5),
            _ => {
                pixels!(0, lz as i32 - 6);
                let t = br.read_bit() as usize;
                if t != c {
                    if p < cols {
                        push_change!(cur, nn, p);
                    }
                    c = t;
                }
                break Ok(());
            }
        }
        if br.overrun() {
            break Err(Fail::Invalid);
        }
    };
    *pos = p;
    *color = c;
    *n = nn;
    res
}

struct Decoder<'a> {
    br: BitReader<'a>,
    cols: i32,
    k: i32,
    byte_align: bool,
    /// EOLs are in use (EndOfLine, or at least one EOL has been seen).
    eols_expected: bool,
    /// Reference line changing elements, followed by sentinels at `cols`.
    ref_line: Vec<i32>,
    n_ref: usize,
    /// Coding line changing elements.
    cur_line: Vec<i32>,
    n_cur: usize,
    /// Pixel position reached in the current row (for partial rows).
    progress: i32,
}

impl<'a> Decoder<'a> {
    fn new(data: &'a [u8], p: &CcittParams) -> Self {
        let cols = p.columns as i32;
        // Wider ones are refused right after.
        let size = p.columns.min(MAX_COLUMNS) as usize + 8;
        let mut d = Decoder {
            br: BitReader::new(data),
            cols,
            k: p.k,
            byte_align: p.encoded_byte_align,
            eols_expected: p.end_of_line,
            ref_line: vec![cols; size],
            n_ref: 0,
            cur_line: vec![cols; size],
            n_cur: 0,
            progress: 0,
        };
        d.set_sentinels();
        d
    }

    fn set_sentinels(&mut self) {
        let n = self.n_ref;
        for v in &mut self.ref_line[n..n + 6] {
            *v = self.cols;
        }
    }

    /// Looks for an EOL at the current position, skipping any number of fill
    /// zero bits. Consumes the EOL only when one is found.
    fn try_eol(&mut self) -> EolScan {
        let br = &mut self.br;
        br.refill();
        let lz = br.buf.leading_zeros();
        if (lz as usize) >= br.remaining() {
            return EolScan::End;
        }
        if lz < 11 {
            return EolScan::NotFound;
        }
        loop {
            br.refill();
            let lz = br.buf.leading_zeros().min(32);
            if (lz as usize) >= br.remaining() {
                return EolScan::End;
            }
            if lz < 32 {
                br.consume(lz + 1);
                return EolScan::Found;
            }
            br.consume(32);
        }
    }

    /// Handles alignment, EOLs, RTC/EOFB and tag bits before a row.
    /// Returns `None` at the end of the data, else whether the row is 2-D.
    fn row_start(&mut self, first: bool) -> Option<bool> {
        let k = self.k;
        // With EOLs and K >= 0, the fill bits precede the EOL: the zero skip
        // in try_eol handles them, so alignment is only a fallback.
        let mut retry_aligned = false;
        if k < 0 {
            if self.byte_align && !first {
                self.br.align();
            }
        } else if self.byte_align {
            if self.eols_expected {
                retry_aligned = true;
            } else {
                self.br.align();
            }
        }
        let mut eols = 0;
        let mut tag = None;
        loop {
            match self.try_eol() {
                EolScan::End => return None,
                EolScan::Found => {
                    eols += 1;
                    self.eols_expected = true;
                    if eols >= 2 {
                        return None; // RTC / EOFB
                    }
                    if k > 0 {
                        tag = Some(self.br.read_bit());
                    }
                }
                EolScan::NotFound => {
                    if retry_aligned && eols == 0 {
                        retry_aligned = false;
                        self.br.align();
                        continue;
                    }
                    break;
                }
            }
        }
        Some(match k {
            k if k < 0 => true,
            0 => false,
            _ => tag.unwrap_or_else(|| self.br.read_bit()) == 0,
        })
    }

    /// Decodes a one-dimensionally coded row into `cur_line`.
    fn decode_1d(&mut self) -> Result<(), Fail> {
        let cols = self.cols;
        let br = &mut self.br;
        let cur = &mut self.cur_line[..];
        let mut a0: i32 = 0;
        let mut color = 0usize;
        let mut n = 0usize;
        let res = loop {
            if a0 >= cols {
                break Ok(());
            }
            match read_run(br, color != 0) {
                Ok(run) => {
                    a0 = (a0 + run).min(cols);
                    if a0 < cols {
                        push_change!(cur, n, a0);
                    }
                    color ^= 1;
                }
                Err(Fail::Uncompressed) => {
                    if let Err(f) = uncompressed(br, cur, &mut n, cols, &mut a0, &mut color) {
                        break Err(f);
                    }
                }
                Err(f) => break Err(f),
            }
        };
        self.n_cur = n;
        self.progress = a0;
        res
    }

    /// Decodes a two-dimensionally coded row into `cur_line`, using
    /// `ref_line` as the reference line.
    fn decode_2d(&mut self) -> Result<(), Fail> {
        let cols = self.cols;
        let br = &mut self.br;
        let r = &self.ref_line[..];
        let cur = &mut self.cur_line[..];
        let mut a0: i32 = -1;
        let mut color = 0usize;
        let mut bi = 0usize;
        let mut n = 0usize;
        let res = loop {
            if a0 >= cols {
                break Ok(());
            }
            // b1: first changing element on the reference line to the right
            // of a0 with the colour opposite to a0's colour (even indices are
            // white->black changes).
            while bi > 0 && r[bi - 1] > a0 {
                bi -= 1;
            }
            while r[bi] <= a0 {
                bi += 1;
            }
            bi += (bi & 1) ^ color;
            let b1 = r[bi];
            br.refill();
            let m = MODES[br.peek(7)];
            let kind = m & 0xFF;
            let len = (m >> 8) as u32;
            if kind <= 6 {
                br.consume(len);
                let lo = a0.max(0);
                let a1 = (b1 + kind as i32 - 3).clamp(lo, cols);
                if a1 < cols {
                    push_change!(cur, n, a1);
                }
                a0 = a1;
                color ^= 1;
            } else if kind == M_HORIZ {
                br.consume(len);
                let lo = a0.max(0);
                let r1 = match read_run(br, color != 0) {
                    Ok(v) => v,
                    Err(f) => break Err(f),
                };
                let r2 = match read_run(br, color == 0) {
                    Ok(v) => v,
                    Err(f) => {
                        a0 = (lo + r1).min(cols);
                        if a0 < cols {
                            push_change!(cur, n, a0);
                        }
                        break Err(f);
                    }
                };
                let a1 = (lo + r1).min(cols);
                let a2 = (a1 + r2).min(cols);
                if a1 < cols {
                    push_change!(cur, n, a1);
                }
                if a2 < cols {
                    push_change!(cur, n, a2);
                }
                a0 = a2;
            } else if kind == M_PASS {
                br.consume(len);
                a0 = r[bi + 1];
            } else if kind == M_EXT {
                if br.peek(10) & 7 != 7 {
                    break Err(Fail::Extension);
                }
                br.consume(10);
                let mut p = a0.max(0);
                if let Err(f) = uncompressed(br, cur, &mut n, cols, &mut p, &mut color) {
                    a0 = p;
                    break Err(f);
                }
                a0 = p;
            } else if kind == M_EOL {
                break Err(Fail::Eol);
            } else {
                break Err(Fail::Invalid);
            }
        };
        self.n_cur = n;
        self.progress = a0;
        res
    }

    /// Terminates a partially decoded row: pixels after `progress` are white.
    fn finish_partial(&mut self) {
        let n = self.n_cur;
        if n & 1 == 1 {
            let last = self.cur_line[n - 1];
            self.cur_line[n] = self.progress.clamp(last, self.cols);
            self.n_cur = n + 1;
        }
    }

    /// Replaces the current row by a copy of the reference row.
    fn copy_reference(&mut self) {
        let n = self.n_ref;
        let (src, dst) = (&self.ref_line[..n], &mut self.cur_line[..n]);
        dst.copy_from_slice(src);
        self.n_cur = n;
    }

    /// Makes the coding line the reference line for the next row.
    fn next_row(&mut self) {
        std::mem::swap(&mut self.ref_line, &mut self.cur_line);
        self.n_ref = self.n_cur;
        self.set_sentinels();
    }

    /// Skips to the start of the next EOL (zero run >= 11 bits). Returns
    /// false when no EOL is left.
    fn resync(&mut self) -> bool {
        loop {
            self.br.refill();
            let lz = self.br.buf.leading_zeros().min(32);
            let rem = self.br.remaining();
            if rem == 0 || lz as usize >= rem {
                return false;
            }
            if lz >= 11 {
                return true;
            }
            self.br.consume(lz + 1);
        }
    }

    /// Paints the coding line as one packed row appended to `out`.
    fn emit(&self, out: &mut Vec<u8>, stride: usize, black_is_1: bool) {
        let start = out.len();
        let white: u8 = if black_is_1 { 0x00 } else { 0xFF };
        out.resize(start + stride, white);
        let row = &mut out[start..];
        let t = &self.cur_line[..self.n_cur];
        let cols = self.cols as usize;
        for pair in t.chunks(2) {
            let s = pair[0] as usize;
            let e = if pair.len() == 2 { pair[1] as usize } else { cols };
            paint_black(row, s, e.min(cols), black_is_1);
        }
        let tail = cols & 7;
        if tail != 0 {
            row[stride - 1] &= 0xFFu8 << (8 - tail);
        }
    }
}

/// Paints pixels `s..e` black.
#[inline]
fn paint_black(row: &mut [u8], s: usize, e: usize, black_is_1: bool) {
    if s >= e {
        return;
    }
    let sb = s >> 3;
    let eb = e >> 3;
    let head = 0xFFu8 >> (s & 7);
    let tailmask = !(0xFFu8 >> (e & 7));
    if sb == eb {
        apply(&mut row[sb], head & tailmask, black_is_1);
        return;
    }
    apply(&mut row[sb], head, black_is_1);
    if eb > sb + 1 {
        row[sb + 1..eb].fill(if black_is_1 { 0xFF } else { 0x00 });
    }
    if e & 7 != 0 {
        apply(&mut row[eb], tailmask, black_is_1);
    }
}

#[inline(always)]
fn apply(b: &mut u8, mask: u8, set: bool) {
    if set {
        *b |= mask;
    } else {
        *b &= !mask;
    }
}

fn decode_into(d: &mut Decoder<'_>, p: &CcittParams, out: &mut Vec<u8>) -> Result<(), CcittError> {
    if p.columns == 0 || p.columns > MAX_COLUMNS {
        return Err(CcittError(format!("unsupported Columns value {}", p.columns)));
    }
    let stride = (p.columns as usize + 7) / 8;
    // Every row takes at least one bit, which bounds the useful reservation.
    let max_rows_from_data = d.br.data.len().saturating_mul(8).saturating_add(8);
    let reserve_rows = if p.rows > 0 {
        (p.rows as usize).min(max_rows_from_data)
    } else {
        (d.br.data.len().saturating_mul(16) / stride).min(max_rows_from_data)
    };
    out.reserve(reserve_rows.saturating_mul(stride).min(MAX_OUTPUT_BYTES));

    let mut first = true;
    let mut damaged = 0u32;
    let mut rows_done: u64 = 0;
    loop {
        if p.rows > 0 && rows_done >= p.rows as u64 {
            return Ok(());
        }
        if out.len() + stride > MAX_OUTPUT_BYTES {
            return Err(CcittError("decoded image too large".into()));
        }
        let two_d = match d.row_start(first) {
            Some(t) => t,
            None => return Ok(()),
        };
        first = false;
        let res = if two_d { d.decode_2d() } else { d.decode_1d() };
        match res {
            Ok(()) => {
                d.emit(out, stride, p.black_is_1);
                d.next_row();
                if d.br.overrun() {
                    return Err(CcittError("unexpected end of data".into()));
                }
            }
            Err(f) => {
                let eod = d.br.overrun() || d.br.rest_is_zero();
                if !eod
                    && p.k >= 0
                    && d.eols_expected
                    && damaged < p.damaged_rows_before_error
                {
                    damaged += 1;
                    d.copy_reference();
                    d.emit(out, stride, p.black_is_1);
                    d.next_row();
                    if !d.resync() {
                        return Err(CcittError(format!("damaged row: {}", f.message())));
                    }
                } else {
                    if d.progress > 0 {
                        d.finish_partial();
                        d.emit(out, stride, p.black_is_1);
                    }
                    let msg = if eod { "unexpected end of data" } else { f.message() };
                    return Err(CcittError(format!("{} in row {}", msg, rows_done)));
                }
            }
        }
        rows_done += 1;
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// MSB-first bit writer for building test streams.
    #[derive(Default)]
    struct Bits {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }

    impl Bits {
        fn put(&mut self, s: &str) -> &mut Self {
            for c in s.bytes() {
                if c == b' ' {
                    continue;
                }
                self.acc = (self.acc << 1) | (c - b'0') as u32;
                self.n += 1;
                if self.n == 8 {
                    self.out.push(self.acc as u8);
                    self.acc = 0;
                    self.n = 0;
                }
            }
            self
        }
        fn align(&mut self) -> &mut Self {
            while self.n != 0 {
                self.put("0");
            }
            self
        }
        /// Fill bits plus an EOL that ends on a byte boundary.
        fn eol_aligned(&mut self) -> &mut Self {
            while (self.n + 12) % 8 != 0 {
                self.put("0");
            }
            self.put(EOL_CODE)
        }
        fn run(&mut self, black: bool, mut len: u32) -> &mut Self {
            let (term, makeup) = if black {
                (&BLACK_TERM, &BLACK_MAKEUP)
            } else {
                (&WHITE_TERM, &WHITE_MAKEUP)
            };
            while len >= 2624 {
                self.put(EXT_MAKEUP[12]);
                len -= 2560;
            }
            if len >= 1792 {
                self.put(EXT_MAKEUP[(len as usize - 1792) / 64]);
                len %= 64;
            } else if len >= 64 {
                self.put(makeup[len as usize / 64 - 1]);
                len %= 64;
            }
            self.put(term[len as usize])
        }
        fn finish(&mut self) -> Vec<u8> {
            self.align();
            std::mem::take(&mut self.out)
        }
    }

    fn params(k: i32, cols: u32, rows: u32) -> CcittParams {
        CcittParams { k, columns: cols, rows, black_is_1: true, ..Default::default() }
    }

    /// Expected packed row (black = 1) from a list of black spans.
    fn row_bits(cols: usize, spans: &[(usize, usize)]) -> Vec<u8> {
        let mut r = vec![0u8; (cols + 7) / 8];
        for &(s, e) in spans {
            for x in s..e {
                r[x / 8] |= 0x80 >> (x % 8);
            }
        }
        r
    }

    #[test]
    fn tables_are_prefix_free() {
        let mut all: Vec<Vec<&str>> = Vec::new();
        for (t, m) in [(&WHITE_TERM, &WHITE_MAKEUP), (&BLACK_TERM, &BLACK_MAKEUP)] {
            let mut v: Vec<&str> = t.iter().chain(m.iter()).chain(EXT_MAKEUP.iter()).copied().collect();
            v.push(EOL_CODE);
            all.push(v);
        }
        for v in &all {
            for (i, a) in v.iter().enumerate() {
                for (j, b) in v.iter().enumerate() {
                    assert!(i == j || !b.starts_with(a), "{a} prefixes {b}");
                }
            }
        }
    }

    #[test]
    fn every_run_length_decodes() {
        // One 1-D row per run length, both colours, including runs that need
        // several extended make-up codes.
        let lengths: Vec<u32> = (0..=2600).chain([2623, 2624, 2625, 3000, 5120, 5183, 9999]).collect();
        for &len in &lengths {
            for black in [false, true] {
                let cols = len + 5;
                let mut b = Bits::default();
                if black {
                    b.run(false, 2).run(true, len).run(false, 3);
                } else {
                    b.run(false, len).run(true, 5);
                }
                let data = b.finish();
                let (out, err) = decode(&data, &params(0, cols, 1));
                assert!(err.is_none(), "len {len} black {black}: {err:?}");
                let spans = if black { vec![(2, 2 + len as usize)] } else { vec![(len as usize, cols as usize)] };
                assert_eq!(out, row_bits(cols as usize, &spans), "len {len} black {black}");
            }
        }
    }

    #[test]
    fn g4_modes() {
        // Row 1 (ref all white): H(W3,B2) then V0 to end -> black 3..5.
        // Row 2: V0 (b1=3), VR1 (b1 of black->white =5 -> 6), V0 to end.
        // Row 3: P (b1=3,b2=6 -> a0=6), V0 (b1 = cols) -> all white.
        // Row 4: VL3 needs b1 >= 3: ref (row 3) all white -> b1 = 10, a1 = 7;
        //        then VL1: b1 = 10 again (cols) -> a1 = 9; then V0 -> 10.
        let cols = 10;
        let mut b = Bits::default();
        b.put("001").run(false, 3).run(true, 2).put("1");
        b.put("1 011 1");
        b.put("0001 1");
        b.put("0000010 010 1");
        b.put("000000000001 000000000001");
        let data = b.finish();
        let (out, err) = decode(&data, &params(-1, cols, 0));
        assert!(err.is_none(), "{err:?}");
        let mut exp = Vec::new();
        exp.extend(row_bits(10, &[(3, 5)]));
        exp.extend(row_bits(10, &[(3, 6)]));
        exp.extend(row_bits(10, &[]));
        exp.extend(row_bits(10, &[(7, 9)]));
        assert_eq!(out, exp);
    }

    #[test]
    fn g4_all_white_and_eofb() {
        let mut b = Bits::default();
        for _ in 0..5 {
            b.put("1");
        }
        b.put("000000000001000000000001").put("1111"); // garbage after EOFB
        let data = b.finish();
        let (out, err) = decode(&data, &params(-1, 1728, 0));
        assert!(err.is_none());
        assert_eq!(out.len(), 5 * 216);
        assert!(out.iter().all(|&x| x == 0));
        // PDF default polarity: white = 1.
        let p = CcittParams { k: -1, ..Default::default() };
        let (out, err) = decode(&data, &p);
        assert!(err.is_none());
        assert!(out.iter().all(|&x| x == 0xFF));
        // Rows limit.
        let (out, _) = decode(&data, &params(-1, 1728, 3));
        assert_eq!(out.len(), 3 * 216);
    }

    #[test]
    fn g4_byte_aligned() {
        let mut b = Bits::default();
        b.put("001").run(false, 3).run(true, 2).put("1").align();
        b.put("111").align();
        b.put("111").align();
        let data = b.finish();
        let mut p = params(-1, 16, 0);
        p.encoded_byte_align = true;
        let (out, err) = decode(&data, &p);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, [row_bits(16, &[(3, 5)]), row_bits(16, &[(3, 5)]), row_bits(16, &[(3, 5)])].concat());
    }

    #[test]
    fn g3_1d_with_eols_and_rtc() {
        let mut b = Bits::default();
        b.put(EOL_CODE).run(false, 4).run(true, 4);
        b.put("0000").put(EOL_CODE).run(false, 0).run(true, 8); // fill bits
        for _ in 0..6 {
            b.put(EOL_CODE);
        }
        let data = b.finish();
        let (out, err) = decode(&data, &params(0, 8, 0));
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, vec![0x0F, 0xFF]);
    }

    #[test]
    fn g3_1d_byte_aligned_eols() {
        let exp = [
            row_bits(2048, &[(3, 2048)]),
            row_bits(2048, &[]),
            row_bits(2048, &[(1800, 2048)]),
        ]
        .concat();
        // Fill bits before each EOL so that the EOL ends on a byte boundary;
        // the second row starts with an extended make-up code.
        let mut b = Bits::default();
        b.eol_aligned().run(false, 3).run(true, 2045);
        b.eol_aligned().run(false, 2048);
        b.eol_aligned().run(false, 1800).run(true, 248);
        let data = b.finish();
        for eol in [false, true] {
            let mut p = params(0, 2048, 0);
            p.encoded_byte_align = true;
            p.end_of_line = eol;
            let (out, err) = decode(&data, &p);
            assert!(err.is_none(), "{err:?}");
            assert_eq!(out, exp);
        }
        // No EOLs, every row starts on a byte boundary (TIFF "CCITT RLE"
        // style), including a long white run after padding.
        let mut b = Bits::default();
        b.run(false, 3).run(true, 2045).align();
        b.run(false, 2048).align();
        b.run(false, 1800).run(true, 248).align();
        let data = b.finish();
        let mut p = params(0, 2048, 0);
        p.encoded_byte_align = true;
        let (out, err) = decode(&data, &p);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, exp);
    }

    #[test]
    fn g3_2d_tags() {
        // K > 0: EOL + tag bit before every row, RTC = 6 x (EOL + 1).
        let mut b = Bits::default();
        b.put(EOL_CODE).put("1").run(false, 2).run(true, 3).run(false, 3);
        b.put(EOL_CODE).put("0").put("1 1 1"); // copy of the previous row
        b.put(EOL_CODE).put("0").put("010 1 1"); // VL1: black starts at 1
        for _ in 0..6 {
            b.put(EOL_CODE).put("1");
        }
        let data = b.finish();
        let (out, err) = decode(&data, &params(1, 8, 0));
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, vec![0x38, 0x38, 0x78]);
        // Same without EOLs (tag bits only).
        let mut b = Bits::default();
        b.put("1").run(false, 2).run(true, 3).run(false, 3);
        b.put("0").put("1 1 1");
        b.put("0").put("010 1 1");
        let data = b.finish();
        let (out, err) = decode(&data, &params(4, 8, 3));
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, vec![0x38, 0x38, 0x78]);
    }

    #[test]
    fn uncompressed_mode() {
        // 2-D: enter uncompressed mode, pixels 0 1 0 0 1 | 0 0 0 0 0 (5
        // whites), exit with two whites ("00") and tag 0 (next run white),
        // then V0 to the end (ref all white -> b1 = cols).
        let mut b = Bits::default();
        b.put("0000001111");
        b.put("01").put("001").put("000001").put("000000001 0");
        b.put("1");
        let data = b.finish();
        let (out, err) = decode(&data, &params(-1, 16, 1));
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, row_bits(16, &[(1, 2), (4, 5)]));
        // 1-D: extension 000000001111 in place of the white run, black pixel,
        // exit with tag 1 (next run black), black run 2, white run rest.
        let mut b = Bits::default();
        b.put("000000001111").put("1").put("0000001 1");
        b.run(true, 2).run(false, 5);
        let data = b.finish();
        let (out, err) = decode(&data, &params(0, 8, 1));
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, row_bits(8, &[(0, 3)]));
    }

    #[test]
    fn damaged_rows_recovery() {
        let mut b = Bits::default();
        b.put(EOL_CODE).run(false, 4).run(true, 4);
        b.put(EOL_CODE).run(false, 2).run(true, 1).put("000000000101"); // invalid
        b.put(EOL_CODE).run(false, 1).run(true, 7);
        let data = b.finish();
        let mut p = params(0, 8, 0);
        p.end_of_line = true;
        let (out, err) = decode(&data, &p);
        assert!(err.is_some());
        assert_eq!(out, vec![0x0F, 0x20]); // partial row: white after pixel 3
        p.damaged_rows_before_error = 1;
        let (out, err) = decode(&data, &p);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(out, vec![0x0F, 0x0F, 0x7F]);
    }

    #[test]
    fn truncated_and_bad_params() {
        let mut b = Bits::default();
        b.put("001").run(false, 100).run(true, 50).put("1").put("1");
        let data = b.finish();
        let (out, err) = decode(&data[..1], &params(-1, 400, 2));
        assert!(err.is_some());
        assert!(out.len() <= 50);
        let (out, err) = decode(&data, &params(-1, 0, 2));
        assert!(out.is_empty() && err.is_some());
        let (_, err) = decode(&[], &params(-1, 100, 0));
        assert!(err.is_none());
        let (out, err) = decode(&[], &params(-1, 100, 5));
        assert!(out.is_empty() && err.is_none());
    }

    #[test]
    fn fuzz_never_panics() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // A valid stream to mutate.
        let mut b = Bits::default();
        for i in 0..40u32 {
            b.put("001").run(false, i % 37).run(true, 1 + i % 11).put("1 011 010 1");
        }
        let base = b.finish();
        for iter in 0..3000 {
            let mut data = if iter % 2 == 0 {
                (0..(rnd() % 200) as usize).map(|_| rnd() as u8).collect::<Vec<u8>>()
            } else {
                let mut d = base.clone();
                for _ in 0..1 + rnd() % 4 {
                    let i = (rnd() as usize) % d.len();
                    d[i] ^= 1 << (rnd() % 8);
                }
                d.truncate((rnd() as usize) % (d.len() + 1));
                d
            };
            if iter % 7 == 0 {
                data.extend_from_slice(&[0, 0, 0x10, 0x01]);
            }
            let r = rnd();
            let p = CcittParams {
                k: [-1, 0, 1, 4][(r % 4) as usize],
                end_of_line: r & 16 != 0,
                encoded_byte_align: r & 32 != 0,
                columns: [1, 7, 8, 64, 100, 1728][((r >> 8) % 6) as usize],
                rows: [0, 1, 10][((r >> 12) % 3) as usize],
                end_of_block: r & 64 != 0,
                black_is_1: r & 128 != 0,
                damaged_rows_before_error: ((r >> 16) % 3) as u32,
            };
            let (out, _) = decode(&data, &p);
            let stride = (p.columns as usize + 7) / 8;
            assert_eq!(out.len() % stride, 0);
            if p.rows > 0 {
                assert!(out.len() <= stride * p.rows as usize);
            }
        }
    }
}
