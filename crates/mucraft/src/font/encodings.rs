//! Built-in simple-font encodings and PDF text-string decoding.
//!
//! The tables follow ISO 32000-1 Annex D: the Latin character set table
//! (StandardEncoding, MacRomanEncoding, WinAnsiEncoding, PDFDocEncoding),
//! the expert set (MacExpertEncoding) and the built-in encodings of the
//! Symbol and ZapfDingbats fonts. Each table maps a one-byte character code
//! to a glyph name (`None` = code not encoded).
//!
//! Notes applied from Annex D:
//! * WinAnsiEncoding: every unused code above 0x20 (0x7F, 0x81, 0x8D, 0x8F,
//!   0x90, 0x9D) maps to `bullet`; 0xA0 is a second `space` and 0xAD a
//!   second `hyphen`.
//! * MacRomanEncoding: 0xCA is a second `space`; 0xDB is `currency` (the
//!   pre-Euro Mac OS layout used by PDF). The Mac OS Roman math/Greek
//!   symbols (notequal, infinity, ..., lozenge) are included because Mac
//!   fonts encode them at those codes; `apple` (0xF0) is left undefined.

/// Builds a 256-entry table from runs of consecutive codes. Each run is a
/// start code followed by names for successive codes; `""` leaves a hole.
/// Later runs overwrite earlier ones.
const fn build(runs: &[(u8, &[&'static str])]) -> [Option<&'static str>; 256] {
    let mut table: [Option<&'static str>; 256] = [None; 256];
    let mut r = 0;
    while r < runs.len() {
        let (start, names) = runs[r];
        let mut i = 0;
        while i < names.len() {
            let code = start as usize + i;
            if code < 256 {
                table[code] = if names[i].is_empty() { None } else { Some(names[i]) };
            }
            i += 1;
        }
        r += 1;
    }
    table
}

/// Printable ASCII 0x20..=0x7E with `quotesingle` at 0x27 and `grave` at 0x60
/// (the WinAnsi / MacRoman form). StandardEncoding overrides those two codes.
const ASCII: &[&str] = &[
    "space", "exclam", "quotedbl", "numbersign", "dollar", "percent", "ampersand", "quotesingle",
    "parenleft", "parenright", "asterisk", "plus", "comma", "hyphen", "period", "slash",
    "zero", "one", "two", "three", "four", "five", "six", "seven",
    "eight", "nine", "colon", "semicolon", "less", "equal", "greater", "question",
    "at", "A", "B", "C", "D", "E", "F", "G",
    "H", "I", "J", "K", "L", "M", "N", "O",
    "P", "Q", "R", "S", "T", "U", "V", "W",
    "X", "Y", "Z", "bracketleft", "backslash", "bracketright", "asciicircum", "underscore",
    "grave", "a", "b", "c", "d", "e", "f", "g",
    "h", "i", "j", "k", "l", "m", "n", "o",
    "p", "q", "r", "s", "t", "u", "v", "w",
    "x", "y", "z", "braceleft", "bar", "braceright", "asciitilde",
];

/// ISO 8859-1 letters 0xC0..=0xFF (shared by WinAnsiEncoding).
const LATIN1_LETTERS: &[&str] = &[
    "Agrave", "Aacute", "Acircumflex", "Atilde", "Adieresis", "Aring", "AE", "Ccedilla",
    "Egrave", "Eacute", "Ecircumflex", "Edieresis", "Igrave", "Iacute", "Icircumflex", "Idieresis",
    "Eth", "Ntilde", "Ograve", "Oacute", "Ocircumflex", "Otilde", "Odieresis", "multiply",
    "Oslash", "Ugrave", "Uacute", "Ucircumflex", "Udieresis", "Yacute", "Thorn", "germandbls",
    "agrave", "aacute", "acircumflex", "atilde", "adieresis", "aring", "ae", "ccedilla",
    "egrave", "eacute", "ecircumflex", "edieresis", "igrave", "iacute", "icircumflex", "idieresis",
    "eth", "ntilde", "ograve", "oacute", "ocircumflex", "otilde", "odieresis", "divide",
    "oslash", "ugrave", "uacute", "ucircumflex", "udieresis", "yacute", "thorn", "ydieresis",
];

/// Adobe StandardEncoding (ISO 32000-1 Annex D, "STD" column).
pub static STANDARD: [Option<&str>; 256] = build(&[
    (0x20, ASCII),
    (0x27, &["quoteright"]),
    (0x60, &["quoteleft"]),
    (0xA1, &[
        "exclamdown", "cent", "sterling", "fraction", "yen", "florin", "section", "currency",
        "quotesingle", "quotedblleft", "guillemotleft", "guilsinglleft", "guilsinglright", "fi", "fl",
    ]),
    (0xB1, &[
        "endash", "dagger", "daggerdbl", "periodcentered", "", "paragraph", "bullet",
        "quotesinglbase", "quotedblbase", "quotedblright", "guillemotright", "ellipsis",
        "perthousand", "", "questiondown",
    ]),
    (0xC1, &[
        "grave", "acute", "circumflex", "tilde", "macron", "breve", "dotaccent", "dieresis", "",
        "ring", "cedilla", "", "hungarumlaut", "ogonek", "caron", "emdash",
    ]),
    (0xE1, &["AE", "", "ordfeminine", "", "", "", "", "Lslash", "Oslash", "OE", "ordmasculine"]),
    (0xF1, &["ae", "", "", "", "dotlessi", "", "", "lslash", "oslash", "oe", "germandbls"]),
]);

/// WinAnsiEncoding (Windows code page 1252; Annex D "WIN" column).
pub static WIN_ANSI: [Option<&str>; 256] = build(&[
    (0x20, ASCII),
    (0x7F, &[
        "bullet", "Euro", "bullet", "quotesinglbase", "florin", "quotedblbase", "ellipsis", "dagger",
        "daggerdbl", "circumflex", "perthousand", "Scaron", "guilsinglleft", "OE", "bullet", "Zcaron",
        "bullet",
    ]),
    (0x90, &[
        "bullet", "quoteleft", "quoteright", "quotedblleft", "quotedblright", "bullet", "endash",
        "emdash", "tilde", "trademark", "scaron", "guilsinglright", "oe", "bullet", "zcaron",
        "Ydieresis",
    ]),
    (0xA0, &[
        "space", "exclamdown", "cent", "sterling", "currency", "yen", "brokenbar", "section",
        "dieresis", "copyright", "ordfeminine", "guillemotleft", "logicalnot", "hyphen", "registered",
        "macron", "degree", "plusminus", "twosuperior", "threesuperior", "acute", "mu", "paragraph",
        "periodcentered", "cedilla", "onesuperior", "ordmasculine", "guillemotright", "onequarter",
        "onehalf", "threequarters", "questiondown",
    ]),
    (0xC0, LATIN1_LETTERS),
]);

/// MacRomanEncoding (Annex D "MAC" column, plus the Mac OS Roman symbols).
pub static MAC_ROMAN: [Option<&str>; 256] = build(&[
    (0x20, ASCII),
    (0x80, &[
        "Adieresis", "Aring", "Ccedilla", "Eacute", "Ntilde", "Odieresis", "Udieresis", "aacute",
        "agrave", "acircumflex", "adieresis", "atilde", "aring", "ccedilla", "eacute", "egrave",
        "ecircumflex", "edieresis", "iacute", "igrave", "icircumflex", "idieresis", "ntilde", "oacute",
        "ograve", "ocircumflex", "odieresis", "otilde", "uacute", "ugrave", "ucircumflex", "udieresis",
        "dagger", "degree", "cent", "sterling", "section", "bullet", "paragraph", "germandbls",
        "registered", "copyright", "trademark", "acute", "dieresis", "notequal", "AE", "Oslash",
        "infinity", "plusminus", "lessequal", "greaterequal", "yen", "mu", "partialdiff", "summation",
        "product", "pi", "integral", "ordfeminine", "ordmasculine", "Omega", "ae", "oslash",
        "questiondown", "exclamdown", "logicalnot", "radical", "florin", "approxequal", "Delta",
        "guillemotleft", "guillemotright", "ellipsis", "space", "Agrave", "Atilde", "Otilde", "OE", "oe",
        "endash", "emdash", "quotedblleft", "quotedblright", "quoteleft", "quoteright", "divide",
        "lozenge", "ydieresis", "Ydieresis", "fraction", "currency", "guilsinglleft", "guilsinglright",
        "fi", "fl",
        "daggerdbl", "periodcentered", "quotesinglbase", "quotedblbase", "perthousand", "Acircumflex",
        "Ecircumflex", "Aacute", "Edieresis", "Egrave", "Iacute", "Icircumflex", "Idieresis", "Igrave",
        "Oacute", "Ocircumflex", "", "Ograve", "Uacute", "Ucircumflex", "Ugrave", "dotlessi",
        "circumflex", "tilde", "macron", "breve", "dotaccent", "ring", "cedilla", "hungarumlaut",
        "ogonek", "caron",
    ]),
]);

/// MacExpertEncoding (Annex D expert character set).
pub static MAC_EXPERT: [Option<&str>; 256] = build(&[
    (0x20, &[
        "space", "exclamsmall", "Hungarumlautsmall", "centoldstyle", "dollaroldstyle",
        "dollarsuperior", "ampersandsmall", "Acutesmall", "parenleftsuperior", "parenrightsuperior",
        "twodotenleader", "onedotenleader", "comma", "hyphen", "period", "fraction",
        "zerooldstyle", "oneoldstyle", "twooldstyle", "threeoldstyle", "fouroldstyle",
        "fiveoldstyle", "sixoldstyle", "sevenoldstyle", "eightoldstyle", "nineoldstyle", "colon",
        "semicolon", "", "threequartersemdash", "", "questionsmall",
        "", "", "", "", "Ethsmall", "", "", "onequarter", "onehalf", "threequarters", "oneeighth",
        "threeeighths", "fiveeighths", "seveneighths", "onethird", "twothirds",
        "", "", "", "", "", "", "ff", "fi", "fl", "ffi", "ffl", "parenleftinferior", "",
        "parenrightinferior", "Circumflexsmall", "hypheninferior",
        "Gravesmall", "Asmall", "Bsmall", "Csmall", "Dsmall", "Esmall", "Fsmall", "Gsmall",
        "Hsmall", "Ismall", "Jsmall", "Ksmall", "Lsmall", "Msmall", "Nsmall", "Osmall",
        "Psmall", "Qsmall", "Rsmall", "Ssmall", "Tsmall", "Usmall", "Vsmall", "Wsmall",
        "Xsmall", "Ysmall", "Zsmall", "colonmonetary", "onefitted", "rupiah", "Tildesmall",
    ]),
    (0x81, &[
        "asuperior", "centsuperior", "", "", "", "", "Aacutesmall", "Agravesmall",
        "Acircumflexsmall", "Adieresissmall", "Atildesmall", "Aringsmall", "Ccedillasmall",
        "Eacutesmall", "Egravesmall",
        "Ecircumflexsmall", "Edieresissmall", "Iacutesmall", "Igravesmall", "Icircumflexsmall",
        "Idieresissmall", "Ntildesmall", "Oacutesmall", "Ogravesmall", "Ocircumflexsmall",
        "Odieresissmall", "Otildesmall", "Uacutesmall", "Ugravesmall", "Ucircumflexsmall",
        "Udieresissmall",
        "", "eightsuperior", "fourinferior", "threeinferior", "sixinferior", "eightinferior",
        "seveninferior", "Scaronsmall", "", "centinferior", "twoinferior", "", "Dieresissmall", "",
        "Caronsmall", "osuperior",
        "fiveinferior", "", "commainferior", "periodinferior", "Yacutesmall", "", "dollarinferior",
        "", "", "Thornsmall", "", "nineinferior", "zeroinferior", "Zcaronsmall", "AEsmall",
        "Oslashsmall",
        "questiondownsmall", "oneinferior", "Lslashsmall", "", "", "", "", "", "", "Cedillasmall",
        "", "", "", "", "", "OEsmall",
        "figuredash", "hyphensuperior", "", "", "", "", "exclamdownsmall", "", "Ydieresissmall", "",
        "onesuperior", "twosuperior", "threesuperior", "foursuperior", "fivesuperior", "sixsuperior",
        "sevensuperior", "ninesuperior", "zerosuperior", "", "esuperior", "rsuperior", "tsuperior",
        "", "", "isuperior", "ssuperior", "dsuperior", "", "", "", "", "",
        "lsuperior", "Ogoneksmall", "Brevesmall", "Macronsmall", "bsuperior", "nsuperior",
        "msuperior", "commasuperior", "periodsuperior", "Dotaccentsmall", "Ringsmall",
    ]),
]);

/// Built-in encoding of the Symbol font (Annex D.5).
pub static SYMBOL: [Option<&str>; 256] = build(&[
    (0x20, &[
        "space", "exclam", "universal", "numbersign", "existential", "percent", "ampersand",
        "suchthat", "parenleft", "parenright", "asteriskmath", "plus", "comma", "minus", "period",
        "slash", "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
        "colon", "semicolon", "less", "equal", "greater", "question",
        "congruent", "Alpha", "Beta", "Chi", "Delta", "Epsilon", "Phi", "Gamma", "Eta", "Iota",
        "theta1", "Kappa", "Lambda", "Mu", "Nu", "Omicron",
        "Pi", "Theta", "Rho", "Sigma", "Tau", "Upsilon", "sigma1", "Omega", "Xi", "Psi", "Zeta",
        "bracketleft", "therefore", "bracketright", "perpendicular", "underscore",
        "radicalex", "alpha", "beta", "chi", "delta", "epsilon", "phi", "gamma", "eta", "iota",
        "phi1", "kappa", "lambda", "mu", "nu", "omicron",
        "pi", "theta", "rho", "sigma", "tau", "upsilon", "omega1", "omega", "xi", "psi", "zeta",
        "braceleft", "bar", "braceright", "similar",
    ]),
    (0xA0, &[
        "Euro", "Upsilon1", "minute", "lessequal", "fraction", "infinity", "florin", "club",
        "diamond", "heart", "spade", "arrowboth", "arrowleft", "arrowup", "arrowright", "arrowdown",
        "degree", "plusminus", "second", "greaterequal", "multiply", "proportional", "partialdiff",
        "bullet", "divide", "notequal", "equivalence", "approxequal", "ellipsis", "arrowvertex",
        "arrowhorizex", "carriagereturn",
        "aleph", "Ifraktur", "Rfraktur", "weierstrass", "circlemultiply", "circleplus", "emptyset",
        "intersection", "union", "propersuperset", "reflexsuperset", "notsubset", "propersubset",
        "reflexsubset", "element", "notelement",
        "angle", "gradient", "registerserif", "copyrightserif", "trademarkserif", "product",
        "radical", "dotmath", "logicalnot", "logicaland", "logicalor", "arrowdblboth",
        "arrowdblleft", "arrowdblup", "arrowdblright", "arrowdbldown",
        "lozenge", "angleleft", "registersans", "copyrightsans", "trademarksans", "summation",
        "parenlefttp", "parenleftex", "parenleftbt", "bracketlefttp", "bracketleftex",
        "bracketleftbt", "bracelefttp", "braceleftmid", "braceleftbt", "braceex",
        "", "angleright", "integral", "integraltp", "integralex", "integralbt", "parenrighttp",
        "parenrightex", "parenrightbt", "bracketrighttp", "bracketrightex", "bracketrightbt",
        "bracerighttp", "bracerightmid", "bracerightbt",
    ]),
]);

/// Built-in encoding of the ZapfDingbats font (Annex D.6).
pub static ZAPF_DINGBATS: [Option<&str>; 256] = build(&[
    (0x20, &[
        "space", "a1", "a2", "a202", "a3", "a4", "a5", "a119", "a118", "a117", "a11", "a12", "a13",
        "a14", "a15", "a16",
        "a105", "a17", "a18", "a19", "a20", "a21", "a22", "a23", "a24", "a25", "a26", "a27", "a28",
        "a6", "a7", "a8",
        "a9", "a10", "a29", "a30", "a31", "a32", "a33", "a34", "a35", "a36", "a37", "a38", "a39",
        "a40", "a41", "a42",
        "a43", "a44", "a45", "a46", "a47", "a48", "a49", "a50", "a51", "a52", "a53", "a54", "a55",
        "a56", "a57", "a58",
        "a59", "a60", "a61", "a62", "a63", "a64", "a65", "a66", "a67", "a68", "a69", "a70", "a71",
        "a72", "a73", "a74",
        "a203", "a75", "a204", "a76", "a77", "a78", "a79", "a81", "a82", "a83", "a84", "a97", "a98",
        "a99", "a100",
    ]),
    (0x80, &[
        "a89", "a90", "a93", "a94", "a91", "a92", "a205", "a85", "a206", "a86", "a87", "a88", "a95",
        "a96",
    ]),
    (0xA1, &[
        "a101", "a102", "a103", "a104", "a106", "a107", "a108", "a112", "a111", "a110", "a109",
        "a120", "a121", "a122", "a123",
        "a124", "a125", "a126", "a127", "a128", "a129", "a130", "a131", "a132", "a133", "a134",
        "a135", "a136", "a137", "a138", "a139",
        "a140", "a141", "a142", "a143", "a144", "a145", "a146", "a147", "a148", "a149", "a150",
        "a151", "a152", "a153", "a154", "a155",
        "a156", "a157", "a158", "a159", "a160", "a161", "a163", "a164", "a196", "a165", "a192",
        "a166", "a167", "a168", "a169", "a170",
        "a171", "a172", "a173", "a162", "a174", "a175", "a176", "a177", "a178", "a179", "a193",
        "a180", "a199", "a181", "a200", "a182",
        "", "a201", "a183", "a184", "a197", "a185", "a194", "a198", "a186", "a195", "a187", "a188",
        "a189", "a190", "a191",
    ]),
]);

const fn build_pdf_doc() -> [u16; 256] {
    let mut t = [0u16; 256];
    t[0x09] = 0x09;
    t[0x0A] = 0x0A;
    t[0x0D] = 0x0D;
    let high: [u16; 8] = [0x02D8, 0x02C7, 0x02C6, 0x02D9, 0x02DD, 0x02DB, 0x02DA, 0x02DC];
    let mut i = 0;
    while i < 8 {
        t[0x18 + i] = high[i];
        i += 1;
    }
    let mut c = 0x20;
    while c < 0x7F {
        t[c] = c as u16;
        c += 1;
    }
    let block: [u16; 31] = [
        0x2022, 0x2020, 0x2021, 0x2026, 0x2014, 0x2013, 0x0192, 0x2044, 0x2039, 0x203A, 0x2212,
        0x2030, 0x201E, 0x201C, 0x201D, 0x2018, 0x2019, 0x201A, 0x2122, 0xFB01, 0xFB02, 0x0141,
        0x0152, 0x0160, 0x0178, 0x017D, 0x0131, 0x0142, 0x0153, 0x0161, 0x017E,
    ];
    let mut i = 0;
    while i < 31 {
        t[0x80 + i] = block[i];
        i += 1;
    }
    t[0xA0] = 0x20AC;
    let mut c = 0xA1;
    while c < 0x100 {
        if c != 0xAD {
            t[c] = c as u16;
        }
        c += 1;
    }
    t
}

/// PDFDocEncoding: code -> Unicode scalar value (0 = undefined).
pub static PDF_DOC_ENCODING: [u16; 256] = build_pdf_doc();

/// Looks up a predefined encoding by its PDF name (`/Encoding` value).
/// Besides the four PDF base encodings, `SymbolEncoding` and
/// `ZapfDingbatsEncoding` select the fonts' built-in encodings.
pub fn by_name(name: &[u8]) -> Option<&'static [Option<&'static str>; 256]> {
    match name {
        b"StandardEncoding" => Some(&STANDARD),
        b"WinAnsiEncoding" => Some(&WIN_ANSI),
        b"MacRomanEncoding" => Some(&MAC_ROMAN),
        b"MacExpertEncoding" => Some(&MAC_EXPERT),
        b"SymbolEncoding" => Some(&SYMBOL),
        b"ZapfDingbatsEncoding" => Some(&ZAPF_DINGBATS),
        _ => None,
    }
}

/// Decodes a PDF text string (ISO 32000 §7.9.2.2): UTF-16BE with a FE FF
/// byte-order mark, UTF-8 with an EF BB BF mark (PDF 2.0), otherwise
/// PDFDocEncoding. Language escape sequences (U+001B ... U+001B) in UTF-16
/// strings are removed. Invalid sequences become U+FFFD; never fails.
/// A UTF-16LE mark (FF FE), written by some broken producers, is honoured too.
pub fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest.as_chunks::<2>().0.iter().map(|&p| u16::from_be_bytes(p)));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest.as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes
        .iter()
        .map(|&b| match PDF_DOC_ENCODING[b as usize] {
            0 if b < 0x20 => b as char,
            0 => '\u{FFFD}',
            u => char::from_u32(u as u32).unwrap_or('\u{FFFD}'),
        })
        .collect()
}

fn decode_utf16(units: impl Iterator<Item = u16>) -> String {
    let mut out = String::new();
    let mut in_escape = false;
    for r in char::decode_utf16(units) {
        let c = r.unwrap_or('\u{FFFD}');
        if c == '\u{1B}' {
            in_escape = !in_escape;
        } else if !in_escape {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn count(t: &[Option<&str>; 256]) -> usize {
        t.iter().filter(|e| e.is_some()).count()
    }

    #[test]
    fn spot_checks() {
        assert_eq!(WIN_ANSI[0x80], Some("Euro"));
        assert_eq!(WIN_ANSI[0x93], Some("quotedblleft"));
        assert_eq!(WIN_ANSI[0x27], Some("quotesingle"));
        assert_eq!(WIN_ANSI[0x60], Some("grave"));
        assert_eq!(WIN_ANSI[0x7F], Some("bullet"));
        assert_eq!(WIN_ANSI[0x81], Some("bullet"));
        assert_eq!(WIN_ANSI[0x9D], Some("bullet"));
        assert_eq!(WIN_ANSI[0xA0], Some("space"));
        assert_eq!(WIN_ANSI[0xAD], Some("hyphen"));
        assert_eq!(WIN_ANSI[0xFF], Some("ydieresis"));
        assert_eq!(WIN_ANSI[0x1F], None);
        assert_eq!(MAC_ROMAN[0xA5], Some("bullet"));
        assert_eq!(MAC_ROMAN[0xCA], Some("space"));
        assert_eq!(MAC_ROMAN[0xDB], Some("currency"));
        assert_eq!(MAC_ROMAN[0xF0], None);
        assert_eq!(MAC_ROMAN[0xFF], Some("caron"));
        assert_eq!(MAC_ROMAN[0xF5], Some("dotlessi"));
        assert_eq!(STANDARD[0x27], Some("quoteright"));
        assert_eq!(STANDARD[0x60], Some("quoteleft"));
        assert_eq!(STANDARD[0xA4], Some("fraction"));
        assert_eq!(STANDARD[0xFB], Some("germandbls"));
        assert_eq!(STANDARD[0x80], None);
        assert_eq!(SYMBOL[0x61], Some("alpha"));
        assert_eq!(SYMBOL[0x57], Some("Omega"));
        assert_eq!(SYMBOL[0xA0], Some("Euro"));
        assert_eq!(SYMBOL[0xFE], Some("bracerightbt"));
        assert_eq!(ZAPF_DINGBATS[0x21], Some("a1"));
        assert_eq!(ZAPF_DINGBATS[0xFE], Some("a191"));
        assert_eq!(MAC_EXPERT[0x56], Some("ff"));
        assert_eq!(MAC_EXPERT[0xBE], Some("AEsmall"));
        assert_eq!(MAC_EXPERT[0xFB], Some("Ringsmall"));
        // Sizes of the character sets.
        assert_eq!(count(&STANDARD), 149);
        assert_eq!(count(&WIN_ANSI), 224);
        assert_eq!(count(&MAC_ROMAN), 222);
        assert_eq!(count(&SYMBOL), 189);
        assert_eq!(count(&ZAPF_DINGBATS), 202);
        assert_eq!(count(&MAC_EXPERT), 165);
    }

    #[test]
    fn names_lookup() {
        assert!(std::ptr::eq(by_name(b"WinAnsiEncoding").unwrap(), &WIN_ANSI));
        assert!(std::ptr::eq(by_name(b"MacRomanEncoding").unwrap(), &MAC_ROMAN));
        assert!(std::ptr::eq(by_name(b"StandardEncoding").unwrap(), &STANDARD));
        assert!(std::ptr::eq(by_name(b"MacExpertEncoding").unwrap(), &MAC_EXPERT));
        assert!(by_name(b"Foo").is_none());
    }

    #[test]
    fn pdf_doc_encoding() {
        assert_eq!(PDF_DOC_ENCODING[0x41], 0x41);
        assert_eq!(PDF_DOC_ENCODING[0x18], 0x02D8);
        assert_eq!(PDF_DOC_ENCODING[0x80], 0x2022);
        assert_eq!(PDF_DOC_ENCODING[0x8A], 0x2212);
        assert_eq!(PDF_DOC_ENCODING[0x9E], 0x017E);
        assert_eq!(PDF_DOC_ENCODING[0x9F], 0);
        assert_eq!(PDF_DOC_ENCODING[0xA0], 0x20AC);
        assert_eq!(PDF_DOC_ENCODING[0xAD], 0);
        assert_eq!(PDF_DOC_ENCODING[0xE9], 0xE9);
        assert_eq!(PDF_DOC_ENCODING[0x7F], 0);
    }

    #[test]
    fn text_strings() {
        assert_eq!(decode_pdf_text_string(b"Hello"), "Hello");
        assert_eq!(decode_pdf_text_string(&[0x80, 0xA0, 0xE9, 0x93]), "\u{2022}\u{20AC}\u{E9}\u{FB01}");
        assert_eq!(decode_pdf_text_string(&[0xFE, 0xFF, 0x04, 0x16, 0xD8, 0x3D, 0xDE, 0x00]), "Ж😀");
        // Odd trailing byte ignored, lone surrogate replaced.
        assert_eq!(decode_pdf_text_string(&[0xFE, 0xFF, 0xD8, 0x00, 0x00, 0x41, 0x00]), "\u{FFFD}A");
        // Language escape removed.
        assert_eq!(
            decode_pdf_text_string(&[0xFE, 0xFF, 0, 0x1B, 0, b'e', 0, b'n', 0, 0x1B, 0, b'H', 0, b'i']),
            "Hi"
        );
        assert_eq!(decode_pdf_text_string(&[0xEF, 0xBB, 0xBF, 0xC3, 0xA9]), "é");
        assert_eq!(decode_pdf_text_string(&[0xFF, 0xFE, 0x41, 0x00]), "A");
        assert_eq!(decode_pdf_text_string(&[]), "");
        assert_eq!(decode_pdf_text_string(&[0xFE, 0xFF]), "");
    }

    /// Reads `C code ; ... ; N name` pairs from an AFM file, if present.
    fn afm_encoding(path: &str) -> Option<HashMap<u8, String>> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut map = HashMap::new();
        for line in text.lines() {
            let mut code = None;
            let mut name = None;
            for field in line.split(';') {
                let mut it = field.split_whitespace();
                match (it.next(), it.next()) {
                    (Some("C"), Some(v)) => code = v.parse::<i32>().ok(),
                    (Some("N"), Some(v)) => name = Some(v.to_string()),
                    _ => {}
                }
            }
            if let (Some(c), Some(n)) = (code, name) {
                if (0..256).contains(&c) {
                    map.insert(c as u8, n);
                }
            }
        }
        Some(map)
    }

    /// Cross-checks a table against the encoding vector of a system AFM file.
    fn cross_check(path: &str, table: &[Option<&str>; 256], extras: &[&str]) {
        let Some(afm) = afm_encoding(path) else { return };
        for (code, &ours) in table.iter().enumerate() {
            let theirs = afm.get(&(code as u8)).map(|s| s.as_str());
            match (ours, theirs) {
                (Some(a), Some(b)) => assert_eq!(a, b, "{path}: code {code:#x}"),
                (None, Some(b)) => assert!(extras.contains(&b), "{path}: missing {code:#x} {b}"),
                (Some(a), None) => panic!("{path}: extra {code:#x} {a}"),
                (None, None) => {}
            }
        }
    }

    #[test]
    fn tables_match_system_afm_files() {
        let dir = "/usr/share/fonts/type1/urw-base35";
        cross_check(&format!("{dir}/NimbusSans-Regular.afm"), &STANDARD, &[]);
        cross_check(&format!("{dir}/StandardSymbolsPS.afm"), &SYMBOL, &["apple"]);
        cross_check(&format!("{dir}/D050000L.afm"), &ZAPF_DINGBATS, &[]);
    }
}
