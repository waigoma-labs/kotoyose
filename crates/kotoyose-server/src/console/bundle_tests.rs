use super::*;

fn from(files: &[(&str, &str)]) -> Result<Bundle, String> {
    let files: BTreeMap<String, String> = files
        .iter()
        .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
        .collect();
    bundle("js/main.js", |path| files.get(path).cloned())
}

#[test]
fn modules_become_functions_in_dependency_order_and_lazy_ones_go_to_the_second_file() {
    let out = from(&[
        (
            "js/main.js",
            "// Entry\nimport { a as first, B } from \"./lib/a.js\";\nimport \"./side.js\";\nconst page = () => import(\"./page.js\").then((p) => p.render(first, B));\n",
        ),
        (
            "js/lib/a.js",
            "export const a = 1;\nexport class B {}\nconst x = 2;\nexport { x as y };\n",
        ),
        ("js/side.js", "globalThis.side = true;\n"),
        (
            "js/page.js",
            "import { a } from \"./lib/a.js\";\nexport { y } from \"./lib/a.js\";\nexport function render() { return a; }\n",
        ),
    ])
    .unwrap();
    let at = |text: &str| {
        out.app
            .find(text)
            .unwrap_or_else(|| panic!("{text} in {}", out.app))
    };
    assert!(at("const a = 1;") < at("const { a: first, B } = $m[0];"));
    assert!(at("globalThis.side") < at("$lazy(3)"));
    assert!(out.app.contains("return { a, B, y: x };"));
    assert!(!out.app.contains("Entry") && !out.app.contains("function render"));
    assert!(out.pages.contains("const { a } = $m[0];"));
    assert!(out.pages.contains("const { y: $r0 } = $m[0];"));
    assert!(out.pages.contains("return { y: $r0, render };"));
}

#[test]
fn only_whole_line_comments_and_indents_go_and_literals_stay() {
    let source = "/** Doc\n * more */\nconst url = \"http://a\"; // kept\n  const re = /[/`]\"/g, half = 4 / 2;\n\nconst text = `one\n  // two ${ { a: `in\n   ner` }.a }\n/* three */\nimport x`;\n  /* gone */\nif (re) { url }\n";
    let out = compact_js(source).unwrap().replace(LITERAL, "");
    assert_eq!(
        out,
        "const url = \"http://a\"; // kept\nconst re = /[/`]\"/g, half = 4 / 2;\nconst text = `one\n  // two ${ { a: `in\n   ner` }.a }\n/* three */\nimport x`;\nif (re) { url }\n"
    );
    // 文字列の中の `import` の行は、文として読まない。
    let module = Module::parse(
        "js/a.js",
        "const t = `\nimport { a } from \"./b.js\";\n`;\n",
    )
    .unwrap();
    assert!(module.imports.is_empty());
    assert!(module.body.contains("import { a } from"));
}

#[test]
fn what_it_cannot_keep_correct_is_refused() {
    for (name, files) in [
        (
            "a live binding",
            vec![("js/main.js", "export let a = 1;\n")],
        ),
        (
            "a default export",
            vec![("js/main.js", "export default 1;\n")],
        ),
        (
            "a star export",
            vec![("js/main.js", "export * from \"./a.js\";\n")],
        ),
        (
            "a package",
            vec![("js/main.js", "import { a } from \"a\";\n")],
        ),
        (
            "a missing file",
            vec![("js/main.js", "import { a } from \"./a.js\";\n")],
        ),
        (
            "a cycle",
            vec![
                ("js/main.js", "import { a } from \"./a.js\";\n"),
                (
                    "js/a.js",
                    "import { b } from \"./main.js\";\nexport const a = 1;\n",
                ),
            ],
        ),
    ] {
        assert!(from(&files).is_err(), "{name}");
    }
}

#[test]
fn css_loses_its_comments_but_not_its_strings() {
    assert_eq!(
        compact_css("/* a */\n.a {\n  content: \"/* b */\";\n}\n\n"),
        ".a {\ncontent: \"/* b */\";\n}\n"
    );
}
