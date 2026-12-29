//! Nested and very large Markdown, for the tests of the app's reader and of the iPhone's core, which includes this file.

fn repeated(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes / unit.len())
}

pub fn nested(open: &str, close: &str, bytes: usize) -> String {
    let levels = bytes / (open.len() + close.len());
    format!("{}x{}", open.repeat(levels), close.repeat(levels))
}

pub fn sources(bytes: usize) -> Vec<(&'static str, String)> {
    let stairs = |unit: &str, line: &str| {
        let mut out = String::new();
        for depth in 0.. {
            if out.len() >= bytes {
                break;
            }
            out.push_str(&unit.repeat(depth));
            out.push_str(line);
        }
        out
    };
    vec![
        ("quotes", repeated(">", bytes) + "x"),
        ("quote stairs", stairs(">", "> x\n")),
        ("lists", repeated("- ", bytes) + "x"),
        ("numbered lists", repeated("1. ", bytes) + "x"),
        ("list stairs", stairs("  ", "- x\n")),
        ("lists in quotes", repeated("> - ", bytes) + "x"),
        ("open brackets", repeated("[", bytes)),
        ("brackets", nested("[", "]", bytes)),
        ("links", nested("[", "](a)", bytes)),
        ("images", nested("![", "](a)", bytes)),
        ("emphasis", nested("*a ", " a*", bytes)),
        ("strong", nested("**a ", " a**", bytes)),
        ("delimiter runs", nested("*", "*", bytes)),
        ("strikethrough", nested("~~a ", " a~~", bytes)),
        ("html blocks", nested("<div>", "</div>", bytes)),
        ("open html blocks", repeated("<div>", bytes)),
        ("inline html", format!("a {}", nested("<b>", "</b>", bytes))),
        ("open inline html", format!("a {}", repeated("<b>", bytes))),
        ("formatting in open paragraphs", format!("<div>{}{}", nested("<b>", "", 60), repeated("<p>x", bytes))),
        ("attributes", format!("<div {}>", (0..bytes / 9).map(|n| format!("a{n}=1 ")).collect::<String>())),
        ("emphasis in a label", format!("![{}](a)", nested("*a ", " a*", bytes.min(42 * 1024)))),
        ("emphasis its closers skip", repeated("*a a**a ", bytes / 2) + &repeated("b* ", bytes / 2)),
        ("html in ignored closers", repeated("<div><!--</div>-->", bytes)),
        ("html moved out of a table", format!("<table>{}", repeated("<a>x</a>", bytes))),
        ("details", repeated("<details>\n\n", bytes)),
        ("table cells", format!("|a|\n|-|\n{}", repeated("|", bytes))),
        ("one line", repeated("word ", bytes)),
    ]
}
