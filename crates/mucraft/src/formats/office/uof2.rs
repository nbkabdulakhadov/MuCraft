//! Documents in version 2 of the Unified Office Format: a zip archive with
//! a file for each part. Its elements are those of the first version with a
//! number after their names, some in other places; they are written as one
//! file of the first version.

use super::dom::{Dom, El};
use super::word::escape;
use crate::formats::zip::Zip;
use crate::util::base64_encode;
use std::fmt::Write;

pub fn is_uof(z: &Zip) -> bool {
    z.find("content.xml").is_some() && z.read_name("uof.xml").is_some_and(|d| String::from_utf8_lossy(&d[..d.len().min(4096)]).contains("schemas.uof.org"))
}

/// A name without its number.
fn plain(n: &str) -> &str {
    match n.rsplit_once('_') {
        Some((a, b)) if b.len() == 4 && b.bytes().all(|c| c.is_ascii_hexdigit()) => a,
        _ => n,
    }
}

fn child<'a>(e: El<'a>, name: &str) -> Option<El<'a>> {
    e.elements().find(|k| plain(k.name()) == name)
}

fn below<'a>(e: El<'a>, path: &[&str]) -> Option<El<'a>> {
    path.iter().try_fold(e, |e, n| child(e, n))
}

fn attr<'a>(e: El<'a>, name: &str) -> Option<&'a str> {
    e.all_attrs().find(|a| plain(a.0) == name).map(|a| a.1)
}

/// The kind of a line from its two parts.
fn kind(e: El) -> Option<&'static str> {
    let (line, dash) = (attr(e, "线型"), attr(e, "虚实").unwrap_or(""));
    if line.is_none() && dash.is_empty() && attr(e, "宽度").is_none() {
        return None;
    }
    Some(match line.unwrap_or("single") {
        "none" => "none",
        "single" if dash.ends_with("-dot") && !dash.contains("dash") => "dotted",
        "single" if dash.contains("dash") => "dash",
        "single" => "single",
        _ => "double",
    })
}

struct Flat<'z> {
    z: &'z Zip,
    /// Points to a unit.
    unit: f32,
    out: String,
}

impl Flat<'_> {
    fn open(&mut self, name: &str, attrs: &[(&str, String)]) {
        let _ = write!(self.out, "<{name}");
        for (n, v) in attrs {
            let _ = write!(self.out, " {n}=\"{}\"", v.replace('"', "&quot;").replace('<', "&lt;"));
        }
        self.out.push('>');
    }

    fn close(&mut self, name: &str) {
        let _ = write!(self.out, "</{name}>");
    }

    fn text(&mut self, t: &str) {
        escape(&mut self.out, t);
    }

    fn whole(&mut self, name: &str, attrs: &[(&str, String)], text: &str) {
        self.open(name, attrs);
        self.text(text);
        self.close(name);
    }

    fn inside(&mut self, e: El, depth: u32) {
        for k in e.elements() {
            self.element(k, depth + 1);
        }
    }

    fn element(&mut self, e: El, depth: u32) {
        if depth > 200 {
            return;
        }
        let name = plain(e.name());
        let leaf = e.elements().next().is_none();
        let mut attrs: Vec<(&str, String)> = e.all_attrs().map(|(n, v)| (plain(n), v)).map(|(n, v)| (n.strip_prefix("是否").unwrap_or(n), v.to_string())).collect();
        let said = || {
            let mut t = String::new();
            escape(&mut t, e.text().trim());
            t
        };
        let points = |v: &str| v.trim().parse::<f32>().map(|v| (v * self.unit).to_string()).unwrap_or_default();
        let mut tag = name;
        match name {
            "线" | "箭头" | "内容" if !leaf => return self.inside(e, depth),
            "线类型" => return self.whole("线型", &[], kind(e).unwrap_or("single")),
            "大小" => {
                for (n, to) in [("宽", "宽度"), ("长", "高度")] {
                    if let Some(v) = attr(e, n) {
                        self.whole(to, &[], v);
                    }
                }
                return;
            }
            "长度单位" => tag = "度量单位",
            "日期系统" => return if e.text().trim() == "1904" { self.whole("日期系统-1904", &[], "") },
            "上下标类型" => return self.whole("上下标", &[("值", said())], ""),
            "突出显示颜色" => return self.whole("突出显示", &[("颜色", said())], ""),
            "绝对值" | "相对值" | "跨行" | "跨列" | "删除线" => return self.whole(name, &[("值", said())], ""),
            "缩进" if leaf => return self.whole(name, &[("值", said())], ""),
            "字符间距" => return self.whole(name, &[], &points(&e.text())),
            _ if leaf && name.starts_with("是否") => return self.whole(&name["是否".len()..], &[("值", said())], ""),
            "下划线" | "左" | "上" | "右" | "下" => {
                if let Some(k) = kind(e) {
                    attrs.push(("类型", k.into()));
                }
            }
            "行" => attrs.iter_mut().filter(|a| a.0 == "行高").for_each(|a| a.1 = points(&a.1)),
            "相对" => {
                if let Some(v) = attr(e, "参考点") {
                    attrs.retain(|a| a.0 != "值");
                    attrs.push(("值", v.into()));
                }
            }
            "绕排" => attrs.iter_mut().filter(|a| a.1 == "behind-text").for_each(|a| a.1 = "behindtext".into()),
            "纸张" => attrs.iter_mut().for_each(|a| a.0 = match a.0 { "长" => "高度", "宽" => "宽度", n => n }),
            "锚点" => {
                let mut add = |n: &'static str, v: Option<&str>| attrs.extend(v.map(|v| (n, v.to_string())));
                let size = child(e, "大小");
                add("宽度", size.and_then(|s| attr(s, "宽")));
                add("高度", size.and_then(|s| attr(s, "长")));
                for (n, way) in [("x坐标", "水平"), ("y坐标", "垂直")] {
                    add(n, below(e, &["位置", way, "绝对"]).and_then(|p| attr(p, "值")));
                }
                add("占位符", child(e, "占位符").and_then(|p| attr(p, "类型")));
                add("缩略图", attr(e, "是否显示缩略图"));
                add("类型", child(e, "位置").is_none().then_some("inline"));
                self.open(name, &attrs);
                for k in e.elements().filter(|k| matches!(plain(k.name()), "位置" | "绕排")) {
                    self.element(k, depth + 1);
                }
                return self.close(name);
            }
            "单元格" => {
                if let Some(m) = child(e, "合并") {
                    attrs.extend([("合并列数", "列数"), ("合并行数", "行数")].iter().filter_map(|(to, n)| Some((*to, attr(m, n)?.to_string()))));
                }
            }
            "数据" => {
                let kind = attr(e, "类型").unwrap_or("text");
                // The number is only there as the text that it shows.
                let t: String = e.elements().filter(|k| plain(k.name()) == "句").map(|k| k.text()).collect();
                let t = t.trim();
                let n = t.strip_suffix('%').map_or_else(|| t.parse::<f64>().ok(), |t| t.parse::<f64>().ok().map(|v| v / 100.0));
                attrs.push(("数据类型", kind.into()));
                match (kind, n) {
                    ("boolean", _) => attrs.push(("数据数值", t.to_lowercase())),
                    (_, Some(n)) => attrs.push(("数据数值", n.to_string())),
                    _ => {}
                }
            }
            "图形" => {
                if let Some(p) = child(e, "图片数据引用").or_else(|| child(e, "其他对象引用")) {
                    attrs.push(("其他对象", p.text().trim().into()));
                }
            }
            "翻转" => {
                for way in e.text().trim().chars().filter(|c| matches!(c, 'x' | 'y')) {
                    self.whole(name, &[("方向", way.into())], "");
                }
                return;
            }
            "文本" => {
                tag = "文本内容";
                if let Some(m) = child(e, "边距") {
                    attrs.extend([("左边距", "左"), ("右边距", "右"), ("上边距", "上"), ("下边距", "下")].iter().filter_map(|(to, n)| Some((*to, attr(m, n)?.to_string()))));
                }
                if let Some(v) = child(e, "对齐").and_then(|a| attr(a, "文字对齐")) {
                    attrs.push(("垂直对齐", v.into()));
                }
            }
            "超级链接" => attrs.extend(["链源", "目标"].iter().filter_map(|n| {
                let mut t = String::new();
                escape(&mut t, child(e, n)?.text().trim());
                Some((*n, t))
            })),
            "字体声明" => attrs.extend(child(e, "字体族").map(|f| ("字体族", match f.text().trim() { "roman" => "Roman", "swiss" => "Swiss", "modern" => "Modern", _ => "" }.to_string()))),
            "对象数据" => {
                self.open("其他对象", &attrs);
                if let Some(d) = child(e, "数据") {
                    self.whole("数据", &[], &d.text());
                } else if let Some(d) = child(e, "路径").and_then(|p| self.file(p.text().trim())) {
                    self.whole("数据", &[], &base64_encode(&d));
                }
                return self.close("其他对象");
            }
            "文字表" => {
                self.open(name, &attrs);
                self.table(e, depth);
                return self.close(name);
            }
            _ => {}
        }
        self.open(tag, &attrs);
        if leaf {
            self.text(&e.text());
        }
        self.inside(e, depth);
        self.close(tag);
    }

    /// A file of the archive by the path that a part gives.
    fn file(&self, path: &str) -> Option<Vec<u8>> {
        let path = path.trim_start_matches("./").trim_start_matches('/');
        let last = path.rsplit(['/', '\\']).next().filter(|n| !n.is_empty())?;
        let e = self.z.find(path).or_else(|| self.z.entries.iter().find(|e| e.name.rsplit('/').next() == Some(last)))?;
        self.z.read(e)
    }

    /// The rows of a table: cells without borders have those of the table.
    fn table(&mut self, e: El, depth: u32) {
        let lines = below(e, &["文字表属性", "文字表边框"]);
        let last = e.elements().filter(|r| plain(r.name()) == "行").count();
        let mut row = 0;
        for r in e.elements() {
            if plain(r.name()) != "行" {
                self.element(r, depth + 1);
                continue;
            }
            row += 1;
            self.open("行", &[]);
            let cells = r.elements().filter(|c| plain(c.name()) == "单元格").count();
            let mut cell = 0;
            for c in r.elements() {
                if plain(c.name()) != "单元格" {
                    self.element(c, depth + 1);
                    continue;
                }
                cell += 1;
                self.open("单元格", &[]);
                self.open("单元格属性", &[]);
                let own = child(c, "单元格属性");
                if let Some(p) = own {
                    self.inside(p, depth + 1);
                }
                if let Some(b) = lines.filter(|_| own.and_then(|p| child(p, "边框")).is_none()) {
                    self.open("边框", &[]);
                    for (side, inner, edge) in [("左", "内部竖线", cell == 1), ("上", "内部横线", row == 1), ("右", "内部竖线", cell == cells), ("下", "内部横线", row == last)] {
                        if let Some(l) = child(b, if edge { side } else { inner }) {
                            let mut attrs: Vec<(&str, String)> = ["宽度", "颜色"].iter().filter_map(|n| Some((*n, attr(l, n)?.to_string()))).collect();
                            attrs.push(("类型", kind(l).unwrap_or("none").into()));
                            self.whole(side, &attrs, "");
                        }
                    }
                    self.close("边框");
                }
                self.close("单元格属性");
                for k in c.elements().filter(|k| plain(k.name()) != "单元格属性") {
                    self.element(k, depth + 1);
                }
                self.close("单元格");
            }
            self.close("行");
        }
    }
}

/// The document as one file of the first version.
pub fn flat(z: &Zip) -> Vec<u8> {
    let parts: Vec<Dom> = z.entries.iter().filter(|e| e.name.ends_with(".xml")).take(100).filter_map(|e| z.read(e)).map(Dom::parse).collect();
    let part = |n: &str| parts.iter().map(|p| p.root()).find(|r| plain(r.name()) == n);
    let rules = part("公用处理规则");
    let unit = rules.and_then(|r| child(r, "长度单位")).map(|u| u.text()).unwrap_or_default();
    let unit = match unit.trim() { "cm" => 72.0 / 2.54, "mm" => 72.0 / 25.4, "pt" => 1.0, _ => 72.0 };
    let mut f = Flat { z, unit, out: "<UOF>".into() };
    for (from, to) in [("元数据", "元数据"), ("式样集", "式样集"), ("图形集", "对象集"), ("对象数据集", "对象集"), ("链接集", "链接集")] {
        if let Some(p) = part(from) {
            f.open(to, &[]);
            f.inside(p, 0);
            f.close(to);
        }
    }
    for (from, to) in [("文字处理文档", "文字处理"), ("电子表格文档", "电子表格"), ("演示文稿文档", "演示文稿")] {
        if let Some(p) = part(from) {
            f.open(to, &[]);
            if let Some(r) = rules {
                f.element(r, 0);
            }
            f.open("主体", &[]);
            f.inside(p, 0);
            f.close("主体");
            f.close(to);
            break;
        }
    }
    f.out.push_str("</UOF>");
    f.out.into_bytes()
}

#[cfg(test)]
mod tests {
    use crate::formats::zip::ZipWriter;
    use crate::AnyDocument;

    /// A document of these parts, whose names get numbers.
    fn made(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut z = ZipWriter::new();
        z.add("uof.xml", b"<uof:UOF_0000 xmlns:uof='http://schemas.uof.org/cn/2009/uof' version_0003='2.0'/>", true);
        for (name, x) in parts {
            z.add(name, x.replace("~", "_41AF").as_bytes(), true);
        }
        z.finish()
    }

    fn open(parts: &[(&str, &str)]) -> AnyDocument {
        AnyDocument::from_bytes(made(parts), "").unwrap()
    }

    fn texts() -> Vec<(&'static str, &'static str)> {
        vec![
            ("rules.xml", "<r:公用处理规则~ xmlns:r='r'><r:长度单位~>cm</r:长度单位~></r:公用处理规则~>"),
            ("styles.xml", "<式样集~><字体集~><字体声明~ 标识符~='f' 名称~='Arial'><字体族~>swiss</字体族~></字体声明~></字体集~><自动编号集~><自动编号~ 标识符~='n'><级别~ 级别值~='1'><编号格式~>upper-roman</编号格式~><编号格式表示~>%1)</编号格式表示~></级别~></自动编号~></自动编号集~><段落式样集~><段落式样~ 标识符~='s'><句属性~><字体~ 西文字体引用~='f' 字号~='20'/><是否粗体~>true</是否粗体~></句属性~></段落式样~></段落式样集~></式样集~>"),
            ("hyperlinks.xml", "<链接集~><超级链接~ 标识符~='h'><链源~>L</链源~><目标~>http://example.com/?a=1&amp;b=2</目标~></超级链接~></链接集~>"),
            ("content.xml", "<文字处理文档~><分节~><节属性~><纸张~ 宽~='10' 长~='20'/><页边距~ 左~='1' 右~='1' 上~='1' 下~='1'/></节属性~></分节~><段落~><段落属性~ 式样引用~='s'><自动编号信息~ 编号引用~='n' 编号级别~='1'/></段落属性~><句~><文本串~>one &lt; two</文本串~></句~></段落~><段落~><句~><区域开始~ 标识符~='L' 类型~='hyperlink'/><文本串~>link</文本串~><区域结束~ 标识符引用~='L'/></句~></段落~><文字表~><文字表属性~><列宽集~><列宽~>3</列宽~><列宽~>3</列宽~></列宽集~><文字表边框~><左~ 线型~='single' 宽度~='0.05' 颜色~='#ff0000'/></文字表边框~></文字表属性~><行~><单元格~><单元格属性~><跨列~>2</跨列~></单元格属性~><段落~><句~><文本串~>wide</文本串~></句~></段落~></单元格~></行~></文字表~></文字处理文档~>"),
        ]
    }

    #[test]
    fn text() {
        let parts = texts();
        let d = open(&parts);
        let (w, h) = d.page_size(0);
        assert!((w - 283.5).abs() < 1.0 && (h - 567.0).abs() < 1.0, "{w} {h}");
        let t = d.text(0);
        assert!(["I)", "one < two", "link", "wide"].iter().all(|s| t.contains(s)), "{t}");
        let z = super::Zip::open(made(&parts).into()).unwrap();
        let x = String::from_utf8(super::flat(&z)).unwrap();
        assert!(x.contains("<粗体 值=\"true\">") && x.contains("目标=\"http://example.com/?a=1&amp;b=2\"") && x.contains("<左 宽度=\"0.05\" 颜色=\"#ff0000\" 类型=\"single\">"), "{x}");
    }

    #[test]
    fn sheet() {
        let d = open(&[
            ("styles.xml", "<式样集~><单元格式样集~><单元格式样~ 标识符~='c'><对齐格式~><水平对齐方式~>center</水平对齐方式~><是否自动换行~>true</是否自动换行~></对齐格式~></单元格式样~></单元格式样集~></式样集~>"),
            ("content.xml", "<电子表格文档~><工作表~ 名称~='S'><工作表内容~><列~ 列号~='1' 列宽~='2'/><行~ 行号~='2' 行高~='0.5'><单元格~ 列号~='1' 式样引用~='c'><合并~ 列数~='1' 行数~='0'/><数据~ 类型~='text'><句~><文本串~>rate</文本串~></句~></数据~></单元格~><单元格~ 列号~='3'><数据~ 类型~='number'><句~><文本串~>12.50%</文本串~></句~></数据~></单元格~></行~></工作表内容~></工作表~></电子表格文档~>"),
        ]);
        let t = d.text(0);
        assert!(t.contains("rate") && t.contains("12.50%"), "{t}");
    }

    #[test]
    fn slides() {
        let d = open(&[
            ("rules.xml", "<公用处理规则~><长度单位~>mm</长度单位~><演示文稿~><页面设置集~><页面设置~ 标识符~='P'><纸张~ 宽~='254' 长~='127'/></页面设置~></页面设置集~></演示文稿~></公用处理规则~>"),
            ("graphics.xml", "<图形集~><图形~ 标识符~='g'><预定义图形~><名称~>Rectangle</名称~><属性~><线~><线颜色~>#0000ff</线颜色~><线类型~ 线型~='single' 虚实~='dash'/></线~></属性~></预定义图形~><文本~ 是否自动换行~='true'><边距~ 左~='1'/><内容~><段落~><句~><文本串~>page &lt;number&gt;</文本串~></句~></段落~></内容~></文本~></图形~></图形集~>"),
            ("content.xml", "<演示文稿文档~><母版集~><母版~ 标识符~='M' 类型~='slide' 页面设置引用~='P'><锚点~ 图形引用~='g'><占位符~ 类型~='title'/></锚点~></母版~></母版集~><幻灯片集~><幻灯片~ 母版引用~='M'/><幻灯片~ 母版引用~='M'><锚点~ 图形引用~='g'><位置~><水平~><绝对~ 值~='10'/></水平~><垂直~><绝对~ 值~='10'/></垂直~></位置~><大小~ 宽~='100' 长~='30'/></锚点~></幻灯片~></幻灯片集~></演示文稿文档~>"),
        ]);
        assert_eq!((d.page_count(), d.page_size(0)), (2, (720.0, 360.0)));
        assert_eq!((d.text(0).trim(), d.text(1).trim()), ("", "page 2"));
    }
}
