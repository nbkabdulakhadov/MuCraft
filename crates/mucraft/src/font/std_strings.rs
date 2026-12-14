//! Predefined tables shared by the CFF and Type 1 parsers.
//!
//! * the 391 CFF standard strings (Adobe TN #5176, appendix A),
//! * the predefined CFF encodings (Standard, Expert; appendix B) as
//!   code -> SID tables,
//! * the predefined CFF charsets (ISOAdobe, Expert, ExpertSubset; appendix C),
//! * Adobe StandardEncoding as code -> glyph name.

/// Number of CFF standard strings (SIDs `0..391`).
pub const NUM_STD_STRINGS: usize = 391;

const STD_STRINGS_C: [&str; NUM_STD_STRINGS] = [
    ".notdef", "space", "exclam", "quotedbl", "numbersign", "dollar", "percent", "ampersand",
    "quoteright", "parenleft", "parenright", "asterisk", "plus", "comma", "hyphen", "period",
    "slash", "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    "colon", "semicolon", "less", "equal", "greater", "question", "at", "A", "B", "C", "D",
    "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V",
    "W", "X", "Y", "Z", "bracketleft", "backslash", "bracketright", "asciicircum",
    "underscore", "quoteleft", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l",
    "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "braceleft", "bar",
    "braceright", "asciitilde", "exclamdown", "cent", "sterling", "fraction", "yen", "florin",
    "section", "currency", "quotesingle", "quotedblleft", "guillemotleft", "guilsinglleft",
    "guilsinglright", "fi", "fl", "endash", "dagger", "daggerdbl", "periodcentered",
    "paragraph", "bullet", "quotesinglbase", "quotedblbase", "quotedblright",
    "guillemotright", "ellipsis", "perthousand", "questiondown", "grave", "acute",
    "circumflex", "tilde", "macron", "breve", "dotaccent", "dieresis", "ring", "cedilla",
    "hungarumlaut", "ogonek", "caron", "emdash", "AE", "ordfeminine", "Lslash", "Oslash", "OE",
    "ordmasculine", "ae", "dotlessi", "lslash", "oslash", "oe", "germandbls", "onesuperior",
    "logicalnot", "mu", "trademark", "Eth", "onehalf", "plusminus", "Thorn", "onequarter",
    "divide", "brokenbar", "degree", "thorn", "threequarters", "twosuperior", "registered",
    "minus", "eth", "multiply", "threesuperior", "copyright", "Aacute", "Acircumflex",
    "Adieresis", "Agrave", "Aring", "Atilde", "Ccedilla", "Eacute", "Ecircumflex",
    "Edieresis", "Egrave", "Iacute", "Icircumflex", "Idieresis", "Igrave", "Ntilde", "Oacute",
    "Ocircumflex", "Odieresis", "Ograve", "Otilde", "Scaron", "Uacute", "Ucircumflex",
    "Udieresis", "Ugrave", "Yacute", "Ydieresis", "Zcaron", "aacute", "acircumflex",
    "adieresis", "agrave", "aring", "atilde", "ccedilla", "eacute", "ecircumflex", "edieresis",
    "egrave", "iacute", "icircumflex", "idieresis", "igrave", "ntilde", "oacute",
    "ocircumflex", "odieresis", "ograve", "otilde", "scaron", "uacute", "ucircumflex",
    "udieresis", "ugrave", "yacute", "ydieresis", "zcaron", "exclamsmall", "Hungarumlautsmall",
    "dollaroldstyle", "dollarsuperior", "ampersandsmall", "Acutesmall", "parenleftsuperior",
    "parenrightsuperior", "twodotenleader", "onedotenleader", "zerooldstyle", "oneoldstyle",
    "twooldstyle", "threeoldstyle", "fouroldstyle", "fiveoldstyle", "sixoldstyle",
    "sevenoldstyle", "eightoldstyle", "nineoldstyle", "commasuperior", "threequartersemdash",
    "periodsuperior", "questionsmall", "asuperior", "bsuperior", "centsuperior", "dsuperior",
    "esuperior", "isuperior", "lsuperior", "msuperior", "nsuperior", "osuperior", "rsuperior",
    "ssuperior", "tsuperior", "ff", "ffi", "ffl", "parenleftinferior", "parenrightinferior",
    "Circumflexsmall", "hyphensuperior", "Gravesmall", "Asmall", "Bsmall", "Csmall", "Dsmall",
    "Esmall", "Fsmall", "Gsmall", "Hsmall", "Ismall", "Jsmall", "Ksmall", "Lsmall", "Msmall",
    "Nsmall", "Osmall", "Psmall", "Qsmall", "Rsmall", "Ssmall", "Tsmall", "Usmall", "Vsmall",
    "Wsmall", "Xsmall", "Ysmall", "Zsmall", "colonmonetary", "onefitted", "rupiah",
    "Tildesmall", "exclamdownsmall", "centoldstyle", "Lslashsmall", "Scaronsmall",
    "Zcaronsmall", "Dieresissmall", "Brevesmall", "Caronsmall", "Dotaccentsmall",
    "Macronsmall", "figuredash", "hypheninferior", "Ogoneksmall", "Ringsmall", "Cedillasmall",
    "questiondownsmall", "oneeighth", "threeeighths", "fiveeighths", "seveneighths",
    "onethird", "twothirds", "zerosuperior", "foursuperior", "fivesuperior", "sixsuperior",
    "sevensuperior", "eightsuperior", "ninesuperior", "zeroinferior", "oneinferior",
    "twoinferior", "threeinferior", "fourinferior", "fiveinferior", "sixinferior",
    "seveninferior", "eightinferior", "nineinferior", "centinferior", "dollarinferior",
    "periodinferior", "commainferior", "Agravesmall", "Aacutesmall", "Acircumflexsmall",
    "Atildesmall", "Adieresissmall", "Aringsmall", "AEsmall", "Ccedillasmall", "Egravesmall",
    "Eacutesmall", "Ecircumflexsmall", "Edieresissmall", "Igravesmall", "Iacutesmall",
    "Icircumflexsmall", "Idieresissmall", "Ethsmall", "Ntildesmall", "Ogravesmall",
    "Oacutesmall", "Ocircumflexsmall", "Otildesmall", "Odieresissmall", "OEsmall",
    "Oslashsmall", "Ugravesmall", "Uacutesmall", "Ucircumflexsmall", "Udieresissmall",
    "Yacutesmall", "Thornsmall", "Ydieresissmall", "001.000", "001.001", "001.002", "001.003",
    "Black", "Bold", "Book", "Light", "Medium", "Regular", "Roman", "Semibold",
];

/// The CFF standard strings, indexed by SID.
pub static STD_STRINGS: [&str; NUM_STD_STRINGS] = STD_STRINGS_C;

const fn build_standard_sids() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut c = 32;
    while c <= 126 {
        t[c] = (c - 31) as u16;
        c += 1;
    }
    c = 161;
    while c <= 175 {
        t[c] = (c - 65) as u16;
        c += 1;
    }
    c = 177;
    while c <= 180 {
        t[c] = (c - 66) as u16;
        c += 1;
    }
    c = 182;
    while c <= 189 {
        t[c] = (c - 67) as u16;
        c += 1;
    }
    t[191] = 123;
    c = 193;
    while c <= 200 {
        t[c] = (c - 69) as u16;
        c += 1;
    }
    t[202] = 132;
    t[203] = 133;
    c = 205;
    while c <= 208 {
        t[c] = (c - 71) as u16;
        c += 1;
    }
    t[225] = 138;
    t[227] = 139;
    c = 232;
    while c <= 235 {
        t[c] = (c - 92) as u16;
        c += 1;
    }
    t[241] = 144;
    t[245] = 145;
    c = 248;
    while c <= 251 {
        t[c] = (c - 102) as u16;
        c += 1;
    }
    t
}

/// Adobe StandardEncoding as code -> SID (0 = not encoded).
pub static STANDARD_ENCODING_SIDS: [u16; 256] = build_standard_sids();

const fn build_standard_names() -> [Option<&'static str>; 256] {
    let sids = build_standard_sids();
    let mut t: [Option<&'static str>; 256] = [None; 256];
    let mut c = 0;
    while c < 256 {
        if sids[c] != 0 {
            t[c] = Some(STD_STRINGS_C[sids[c] as usize]);
        }
        c += 1;
    }
    t
}

/// Adobe StandardEncoding glyph names, indexed by character code.
pub static STANDARD_ENCODING: [Option<&str>; 256] = build_standard_names();

const EXPERT_PAIRS: [(u8, u16); 81] = [
    (32, 1), (33, 229), (34, 230), (36, 231), (37, 232), (38, 233), (39, 234), (40, 235),
    (41, 236), (42, 237), (43, 238), (44, 13), (45, 14), (46, 15), (47, 99), (58, 27),
    (59, 28), (60, 249), (61, 250), (62, 251), (63, 252), (65, 253), (66, 254), (67, 255),
    (68, 256), (69, 257), (73, 258), (76, 259), (77, 260), (78, 261), (79, 262), (82, 263),
    (83, 264), (84, 265), (86, 266), (87, 109), (88, 110), (89, 267), (90, 268), (91, 269),
    (93, 270), (94, 271), (95, 272), (96, 273), (123, 300), (124, 301), (125, 302),
    (126, 303), (161, 304), (162, 305), (163, 306), (166, 307), (167, 308), (168, 309),
    (169, 310), (170, 311), (172, 312), (175, 313), (178, 314), (179, 315), (182, 316),
    (183, 317), (184, 318), (188, 158), (189, 155), (190, 163), (191, 319), (192, 320),
    (193, 321), (194, 322), (195, 323), (196, 324), (197, 325), (200, 326), (201, 150),
    (202, 164), (203, 169), (220, 343), (221, 344), (222, 345), (223, 346),
];

const fn build_expert_sids() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < EXPERT_PAIRS.len() {
        let (c, s) = EXPERT_PAIRS[i];
        t[c as usize] = s;
        i += 1;
    }
    // zerooldstyle..nineoldstyle
    let mut c = 48;
    while c <= 57 {
        t[c] = (c + 191) as u16;
        c += 1;
    }
    // Asmall..Zsmall
    c = 97;
    while c <= 122 {
        t[c] = (c + 177) as u16;
        c += 1;
    }
    // foursuperior..ninesuperior, zeroinferior..nineinferior
    c = 204;
    while c <= 219 {
        t[c] = (c + 123) as u16;
        c += 1;
    }
    // Agravesmall..Ydieresissmall
    c = 224;
    while c <= 255 {
        t[c] = (c + 123) as u16;
        c += 1;
    }
    t
}

/// Predefined CFF Expert encoding as code -> SID (0 = not encoded).
pub static EXPERT_ENCODING_SIDS: [u16; 256] = build_expert_sids();

/// Predefined CFF Expert charset (glyph index -> SID), 166 glyphs.
pub static EXPERT_CHARSET: [u16; 166] = [
    0, 1, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 13, 14, 15, 99, 239, 240, 241, 242,
    243, 244, 245, 246, 247, 248, 27, 28, 249, 250, 251, 252, 253, 254, 255, 256, 257, 258,
    259, 260, 261, 262, 263, 264, 265, 266, 109, 110, 267, 268, 269, 270, 271, 272, 273, 274,
    275, 276, 277, 278, 279, 280, 281, 282, 283, 284, 285, 286, 287, 288, 289, 290, 291, 292,
    293, 294, 295, 296, 297, 298, 299, 300, 301, 302, 303, 304, 305, 306, 307, 308, 309, 310,
    311, 312, 313, 314, 315, 316, 317, 318, 158, 155, 163, 319, 320, 321, 322, 323, 324, 325,
    326, 150, 164, 169, 327, 328, 329, 330, 331, 332, 333, 334, 335, 336, 337, 338, 339, 340,
    341, 342, 343, 344, 345, 346, 347, 348, 349, 350, 351, 352, 353, 354, 355, 356, 357, 358,
    359, 360, 361, 362, 363, 364, 365, 366, 367, 368, 369, 370, 371, 372, 373, 374, 375, 376,
    377, 378,
];

/// Predefined CFF ExpertSubset charset (glyph index -> SID), 87 glyphs.
pub static EXPERT_SUBSET_CHARSET: [u16; 87] = [
    0, 1, 231, 232, 235, 236, 237, 238, 13, 14, 15, 99, 239, 240, 241, 242, 243, 244, 245, 246,
    247, 248, 27, 28, 249, 250, 251, 253, 254, 255, 256, 257, 258, 259, 260, 261, 262, 263,
    264, 265, 266, 109, 110, 267, 268, 269, 270, 272, 300, 301, 302, 305, 314, 315, 158, 155,
    163, 320, 321, 322, 323, 324, 325, 326, 150, 164, 169, 327, 328, 329, 330, 331, 332, 333,
    334, 335, 336, 337, 338, 339, 340, 341, 342, 343, 344, 345, 346,
];

/// Number of glyphs covered by the predefined ISOAdobe charset (SID == GID).
pub const ISO_ADOBE_LEN: usize = 229;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_sanity() {
        assert_eq!(STD_STRINGS[34], "A");
        assert_eq!(STD_STRINGS[66], "a");
        assert_eq!(STD_STRINGS[149], "germandbls");
        assert_eq!(STD_STRINGS[228], "zcaron");
        assert_eq!(STD_STRINGS[299], "Zsmall");
        assert_eq!(STD_STRINGS[379], "001.000");
        assert_eq!(STD_STRINGS[390], "Semibold");
        assert_eq!(STANDARD_ENCODING[65], Some("A"));
        assert_eq!(STANDARD_ENCODING[39], Some("quoteright"));
        assert_eq!(STANDARD_ENCODING[194], Some("acute"));
        assert_eq!(STANDARD_ENCODING[251], Some("germandbls"));
        assert_eq!(STANDARD_ENCODING[127], None);
        assert_eq!(STANDARD_ENCODING.iter().filter(|e| e.is_some()).count(), 149);
        let name = |c: usize| STD_STRINGS[EXPERT_ENCODING_SIDS[c] as usize];
        assert_eq!(name(48), "zerooldstyle");
        assert_eq!(name(57), "nineoldstyle");
        assert_eq!(name(97), "Asmall");
        assert_eq!(name(178), "figuredash");
        assert_eq!(name(204), "foursuperior");
        assert_eq!(name(219), "nineinferior");
        assert_eq!(name(255), "Ydieresissmall");
        assert_eq!(EXPERT_ENCODING_SIDS.iter().filter(|&&s| s != 0).count(), 165);
        // Every SID of the expert tables must be a distinct, valid string.
        for cs in [&EXPERT_CHARSET[..], &EXPERT_SUBSET_CHARSET[..]] {
            let mut v = cs.to_vec();
            v.sort();
            v.dedup();
            assert_eq!(v.len(), cs.len());
            assert!(cs.iter().all(|&s| (s as usize) < NUM_STD_STRINGS));
        }
        assert_eq!(STD_STRINGS[EXPERT_CHARSET[165] as usize], "Ydieresissmall");
        assert_eq!(STD_STRINGS[EXPERT_SUBSET_CHARSET[86] as usize], "commainferior");
    }
}
