//! How dates, numbers and amounts of money look in languages and countries,
//! for the formats that leave this to the reader.

/// The habits of a place.
#[derive(Debug, PartialEq)]
pub struct Locale {
    tag: &'static str,
    pub point: char,
    pub group: char,
    /// The short date, as a number format.
    pub date: &'static str,
    /// A positive amount without decimals, as a number format.
    money: &'static str,
    /// Names of months, then of the days from Sunday on.
    names: &'static str,
    /// The usual paper is Letter.
    pub letter: bool,
}

const N: char = '\u{A0}';
const EN: &str = "January February March April May June July August September October November December Sunday Monday Tuesday Wednesday Thursday Friday Saturday";
const DE: &str = "Januar Februar März April Mai Juni Juli August September Oktober November Dezember Sonntag Montag Dienstag Mittwoch Donnerstag Freitag Samstag";
const FR: &str = "janvier février mars avril mai juin juillet août septembre octobre novembre décembre dimanche lundi mardi mercredi jeudi vendredi samedi";
const ES: &str = "enero febrero marzo abril mayo junio julio agosto septiembre octubre noviembre diciembre domingo lunes martes miércoles jueves viernes sábado";
const PT: &str = "janeiro fevereiro março abril maio junho julho agosto setembro outubro novembro dezembro domingo segunda-feira terça-feira quarta-feira quinta-feira sexta-feira sábado";
const NO: &str = "januar februar mars april mai juni juli august september oktober november desember søndag mandag tirsdag onsdag torsdag fredag lørdag";

const fn l(tag: &'static str, point: char, group: char, date: &'static str, money: &'static str, names: &'static str) -> Locale {
    Locale { tag, point, group, date, money, names, letter: false }
}

/// The first of a language is the one for its other countries.
const ALL: &[Locale] = &[
    Locale { letter: true, ..l("en-US", '.', ',', "m/d/yyyy", "$#,##0", EN) },
    l("en-GB", '.', ',', "dd/mm/yyyy", "£#,##0", EN),
    l("en-AU", '.', ',', "d/mm/yyyy", "$#,##0", EN),
    l("en-NZ", '.', ',', "d/mm/yyyy", "$#,##0", EN),
    Locale { letter: true, ..l("en-CA", '.', ',', "yyyy-mm-dd", "$#,##0", EN) },
    l("en-IE", '.', ',', "dd/mm/yyyy", "€#,##0", EN),
    l("en-IN", '.', ',', "dd-mm-yyyy", "₹ #,##0", EN),
    l("en-ZA", ',', N, "yyyy/mm/dd", "R #,##0", EN),
    l("de-DE", ',', '.', "dd.mm.yyyy", "#,##0 €", DE),
    l("de-AT", ',', '.', "dd.mm.yyyy", "€ #,##0", DE),
    l("de-CH", '.', '’', "dd.mm.yyyy", "CHF #,##0", DE),
    l("de-LI", '.', '’', "dd.mm.yyyy", "CHF #,##0", DE),
    l("fr-FR", ',', '\u{202F}', "dd/mm/yyyy", "#,##0 €", FR),
    l("fr-CH", '.', '’', "dd.mm.yyyy", "CHF #,##0", FR),
    Locale { letter: true, ..l("fr-CA", ',', N, "yyyy-mm-dd", "#,##0 $", FR) },
    l("es-ES", ',', '.', "dd/mm/yyyy", "#,##0 €", ES),
    Locale { letter: true, ..l("es-MX", '.', ',', "dd/mm/yyyy", "$#,##0", ES) },
    Locale { letter: true, ..l("es-US", '.', ',', "m/d/yyyy", "$#,##0", ES) },
    l("es-AR", ',', '.', "d/m/yyyy", "$ #,##0", ES),
    l("it-IT", ',', '.', "dd/mm/yyyy", "#,##0 €", "gennaio febbraio marzo aprile maggio giugno luglio agosto settembre ottobre novembre dicembre domenica lunedì martedì mercoledì giovedì venerdì sabato"),
    l("pt-PT", ',', N, "dd/mm/yyyy", "#,##0 €", PT),
    l("pt-BR", ',', '.', "dd/mm/yyyy", "R$ #,##0", PT),
    l("nl-NL", ',', '.', "dd-mm-yyyy", "€ #,##0", "januari februari maart april mei juni juli augustus september oktober november december zondag maandag dinsdag woensdag donderdag vrijdag zaterdag"),
    l("nl-BE", ',', '.', "d/mm/yyyy", "€ #,##0", "januari februari maart april mei juni juli augustus september oktober november december zondag maandag dinsdag woensdag donderdag vrijdag zaterdag"),
    l("ru-RU", ',', N, "dd.mm.yyyy", "#,##0 ₽", "Январь Февраль Март Апрель Май Июнь Июль Август Сентябрь Октябрь Ноябрь Декабрь воскресенье понедельник вторник среда четверг пятница суббота"),
    l("uk-UA", ',', N, "dd.mm.yyyy", "#,##0 ₴", "січень лютий березень квітень травень червень липень серпень вересень жовтень листопад грудень неділя понеділок вівторок середа четвер п'ятниця субота"),
    l("uz-UZ", ',', N, "dd.mm.yyyy", "#,##0 soʻm", "Yanvar Fevral Mart Aprel May Iyun Iyul Avgust Sentabr Oktabr Noyabr Dekabr Yakshanba Dushanba Seshanba Chorshanba Payshanba Juma Shanba"),
    l("kk-KZ", ',', N, "dd.mm.yyyy", "#,##0 ₸", "Қаңтар Ақпан Наурыз Сәуір Мамыр Маусым Шілде Тамыз Қыркүйек Қазан Қараша Желтоқсан Жексенбі Дүйсенбі Сейсенбі Сәрсенбі Бейсенбі Жұма Сенбі"),
    l("pl-PL", ',', N, "dd.mm.yyyy", "#,##0 zł", "styczeń luty marzec kwiecień maj czerwiec lipiec sierpień wrzesień październik listopad grudzień niedziela poniedziałek wtorek środa czwartek piątek sobota"),
    l("cs-CZ", ',', N, "dd.mm.yyyy", "#,##0 Kč", "leden únor březen duben květen červen červenec srpen září říjen listopad prosinec neděle pondělí úterý středa čtvrtek pátek sobota"),
    l("sk-SK", ',', N, "dd.mm.yyyy", "#,##0 €", "január február marec apríl máj jún júl august september október november december nedeľa pondelok utorok streda štvrtok piatok sobota"),
    l("hu-HU", ',', N, "yyyy.mm.dd", "#,##0 Ft", "január február március április május június július augusztus szeptember október november december vasárnap hétfő kedd szerda csütörtök péntek szombat"),
    l("ro-RO", ',', '.', "dd.mm.yyyy", "#,##0 RON", "ianuarie februarie martie aprilie mai iunie iulie august septembrie octombrie noiembrie decembrie duminică luni marți miercuri joi vineri sâmbătă"),
    l("sv-SE", ',', N, "yyyy-mm-dd", "#,##0 kr", "januari februari mars april maj juni juli augusti september oktober november december söndag måndag tisdag onsdag torsdag fredag lördag"),
    l("da-DK", ',', '.', "dd-mm-yyyy", "#,##0 kr.", "januar februar marts april maj juni juli august september oktober november december søndag mandag tirsdag onsdag torsdag fredag lørdag"),
    l("nb-NO", ',', N, "dd.mm.yyyy", "kr #,##0", NO),
    l("no-NO", ',', N, "dd.mm.yyyy", "kr #,##0", NO),
    l("fi-FI", ',', N, "d.m.yyyy", "#,##0 €", "tammikuu helmikuu maaliskuu huhtikuu toukokuu kesäkuu heinäkuu elokuu syyskuu lokakuu marraskuu joulukuu sunnuntai maanantai tiistai keskiviikko torstai perjantai lauantai"),
    l("tr-TR", ',', '.', "dd.mm.yyyy", "#,##0 ₺", "Ocak Şubat Mart Nisan Mayıs Haziran Temmuz Ağustos Eylül Ekim Kasım Aralık Pazar Pazartesi Salı Çarşamba Perşembe Cuma Cumartesi"),
    l("el-GR", ',', '.', "d/m/yyyy", "#,##0 €", "Ιανουάριος Φεβρουάριος Μάρτιος Απρίλιος Μάιος Ιούνιος Ιούλιος Αύγουστος Σεπτέμβριος Οκτώβριος Νοέμβριος Δεκέμβριος Κυριακή Δευτέρα Τρίτη Τετάρτη Πέμπτη Παρασκευή Σάββατο"),
    l("id-ID", ',', '.', "dd/mm/yyyy", "Rp#,##0", "Januari Februari Maret April Mei Juni Juli Agustus September Oktober November Desember Minggu Senin Selasa Rabu Kamis Jumat Sabtu"),
    l("vi-VN", ',', '.', "dd/mm/yyyy", "#,##0 ₫", EN),
    l("he-IL", '.', ',', "dd/mm/yyyy", "#,##0 ₪", EN),
    l("ar-SA", '.', ',', "dd/mm/yyyy", "#,##0 SAR", EN),
    l("ja-JP", '.', ',', "yyyy/mm/dd", "¥#,##0", ""),
    l("zh-CN", '.', ',', "yyyy/m/d", "¥#,##0", ""),
    l("zh-TW", '.', ',', "yyyy/m/d", "NT$#,##0", ""),
    l("ko-KR", '.', ',', "yyyy-mm-dd", "₩#,##0", ""),
];

/// Whether this is a language, perhaps with a script and a region.
pub fn is_tag(t: &str) -> bool {
    let mut p = t.split('-').peekable();
    let letters = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic());
    if !p.next().is_some_and(|s| letters(s, 2..=3)) {
        return false;
    }
    p.next_if(|s| letters(s, 4..=4));
    p.next_if(|s| letters(s, 2..=2) || s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()));
    p.next().is_none()
}

/// The habits for a tag such as `de-AT`.
pub fn find(tag: &str) -> Option<&'static Locale> {
    let mut p = tag.split('-');
    let lang = p.next()?.to_ascii_lowercase();
    let whole = p.filter(|s| s.len() != 4).fold(lang.clone(), |t, s| t + "-" + &s.to_ascii_uppercase());
    ALL.iter().find(|l| l.tag == whole).or_else(|| ALL.iter().find(|l| l.tag.split('-').next() == Some(&lang[..])))
}

impl Locale {
    /// Month `m` from 1, or with 13 and more a day of the week.
    pub fn name(&self, m: usize, short: bool) -> String {
        let Some(n) = self.names.split(' ').nth(m - 1).filter(|n| !n.is_empty()) else {
            // Months are counted where characters are Chinese.
            let days = ["日", "月", "火", "水", "木", "金", "土"];
            let zh = ["日", "一", "二", "三", "四", "五", "六"];
            return match m {
                0..=12 if self.tag == "ko-KR" => format!("{m}월"),
                0..=12 => format!("{m}月"),
                _ if self.tag == "ko-KR" => ["일", "월", "화", "수", "목", "금", "토"][m - 13].into(),
                _ if self.tag == "ja-JP" => days[m - 13].into(),
                _ => format!("周{}", zh[m - 13]),
            };
        };
        n.chars().take(if short { 3 } else { usize::MAX }).collect()
    }

    /// The built-in formats that differ here.
    pub fn builtin(&self, id: u32) -> Option<String> {
        // Signs of money are no letters of formats.
        let text = |t: &str| if t.is_empty() { String::new() } else { format!("\"{t}\"") };
        let (a, b) = self.money.split_once("#,##0").map(|(a, b)| (text(a), text(b))).unwrap_or_default();
        let money = |decimals: &str| format!("{a}#,##0{decimals}{b}");
        let book = |decimals: &str, none: &str| {
            // Signs stand at the edge of the cell, digits below each other.
            format!("_-{a}* #,##0{decimals}{b}_-;-{a}* #,##0{decimals}{b}_-;_-{a}* \"-\"{none}{b}_-;_-@_-")
        };
        Some(match id {
            5 | 6 => format!("{0};-{0}", money("")),
            7 | 8 => format!("{0};-{0}", money(".00")),
            14 => self.date.into(),
            22 => format!("{} h:mm", self.date),
            42 => book("", ""),
            44 => book(".00", "??"),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::numfmt::format_in;
    use super::*;

    #[test]
    fn tags() {
        for (t, good) in [("de", true), ("de-DE", true), ("sr-Latn-RS", true), ("es-419", true), ("de_DE", false), ("en-US-x", false), ("", false), ("d", false)] {
            assert_eq!(is_tag(t), good, "{t}");
        }
        let tag = |t: &str| find(t).map(|l| l.tag);
        assert_eq!((tag("DE-at"), tag("de"), tag("uz-Latn-UZ"), tag("es-419"), tag("xx")), (Some("de-AT"), Some("de-DE"), Some("uz-UZ"), Some("es-ES"), None));
        // Every place has the names of twelve months and seven days, or none.
        assert!(ALL.iter().all(|l| l.names.is_empty() || l.names.split(' ').count() == 19), "{:?}", ALL.iter().find(|l| l.names.split(' ').count() != 19));
    }

    #[test]
    fn money_and_dates() {
        let show = |t: &str, id: u32, v: f64| {
            let l = find(t).unwrap();
            format_in(&l.builtin(id).unwrap_or_else(|| super::super::numfmt::builtin(id).into()), v, false, Some(l)).text.replace(['\u{A0}', '\u{202F}'], " ")
        };
        assert_eq!((show("de-DE", 7, -1234.5), show("de-DE", 14, 46030.0)), ("-1.234,50 €".into(), "08.01.2026".into()));
        assert_eq!((show("uz-UZ", 7, 1234.5), show("uz-UZ", 17, 46030.0)), ("1 234,50 soʻm".into(), "Yan-26".into()));
        assert_eq!((show("nb-NO", 5, 1234.0), show("fr-FR", 4, 1234567.0)), ("kr 1 234".into(), "1 234 567,00".into()));
        assert_eq!((show("ja-JP", 17, 46030.0), show("zh-CN", 14, 46030.0)), ("1月-26".into(), "2026/1/8".into()));
        assert_eq!(show("de-DE", 0, 0.5), "0,5");
    }
}
