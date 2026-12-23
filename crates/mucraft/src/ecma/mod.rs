//! Scripts (ECMAScript 2024): trees, code for a small machine, and the
//! objects of the language.

mod compile;
mod lib_core;
mod lib_data;
mod lib_text;
mod module;
mod object;
mod parse;
mod value;
mod vm;

pub use object::R;
pub use value::{key, make, Elem, Host, Key, Kind, ObjRc, Str, Value, CHANGE, LIST, WRITE};
pub use vm::{Interp, Loader};

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What a script prints, and what it answers.
    fn run(text: &str) -> (Vec<String>, String) {
        let text = text.to_string();
        let t = std::thread::Builder::new().stack_size(96 << 20).spawn(move || {
            let mut it = Interp::new();
            it.room = 64 << 20;
            let out: Rc<RefCell<Vec<String>>> = Default::default();
            let o = out.clone();
            let g = it.global.clone();
            it.method(&g, "print", 1, move |_, _, a| {
                o.borrow_mut().push(a.iter().map(Value::to_str).collect::<Vec<_>>().join(" "));
                Ok(Value::Undef)
            });
            let r = match it.eval(&text, "test.js") {
                Ok(v) => v.to_str(),
                Err(e) => it.describe(&e),
            };
            for e in it.take_unheard() {
                out.borrow_mut().push(it.describe(&e));
            }
            let l = out.borrow().clone();
            (l, r)
        });
        t.expect("a thread").join().expect("no panic")
    }

    #[test]
    fn the_language() {
        assert_eq!(run(include_str!("tests.js")).0, ["ok 166 bad 0"]);
    }

    #[test]
    fn failures_say_where() {
        assert_eq!(run("function f() {\n  throw new TypeError('no')\n}\nf()").1, "TypeError: no\n    at f (test.js:2)\n    at <anonymous> (test.js:4)");
        assert_eq!(run("let a = 1;\nlet a = ;").1, "SyntaxError: unexpected ';'\n    at test.js:2");
        assert_eq!(run("Promise.reject(new Error('late'))").0, ["Error: late"]);
        for t in ["`\\", "f`\\u", "'\\", "/a/\u{49a}"] {
            assert!(run(t).1.starts_with("SyntaxError"), "{t}");
        }
    }

    #[test]
    fn modules() {
        let mut it = Interp::new();
        it.loader = Some(Rc::new(|_, name, _| {
            let t = match name {
                "a" => "export let n = 1; export function up() { n++ } export default class A {} export * from 'b'",
                "b" => "import { n } from 'a'; export const seen = () => n; export { seen as other }",
                _ => return Err(format!("there is no {name}")),
            };
            Ok((name.to_string(), t.to_string()))
        }));
        let t = "import A, { n, up, seen as s } from 'a'; import * as all from 'a'; up(); up();
            globalThis.r = [n, s(), A.name, Object.keys(all).join()].join(' ');
            const m = await import('b'); globalThis.r += ' ' + m.other(); await import('c').catch(e => { globalThis.r += ' ' + e.message })";
        assert!(it.run_module_text(t, "main").is_ok());
        it.run_jobs();
        assert_eq!(it.eval("r", "").map(|v| v.to_str()).ok().as_deref(), Some("3 3 A default,n,other,seen,up 3 there is no c"));
    }
}
