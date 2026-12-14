use super::print::decode_entities;
use super::*;

fn fmt(src: &str) -> String {
    HtmlFormat.format(src).unwrap()
}

#[test]
fn formats_fragment() {
    let out = fmt("<div><p>Hi   <b>there</b></p><br><img src=x></div>");
    assert_eq!(out, "<div>\n  <p>\n    Hi\n    <b>there</b>\n  </p>\n  <br>\n  <img src=\"x\">\n</div>\n");
}

#[test]
fn formats_document_and_previews() {
    let src = "<!DOCTYPE html><html><head><title>T</title></head><body><h1 id=a>X</h1></body></html>";
    let out = fmt(src);
    assert!(out.starts_with("<!DOCTYPE html>\n<html>\n  <head>"), "{out}");
    assert!(out.contains("    <title>T</title>\n"), "{out}");
    let Preview::Tree(v) = HtmlFormat.preview(src).unwrap() else { panic!() };
    assert_eq!(v[0]["tag"], "html");
    assert_eq!(v[0]["children"][1]["children"][0]["attrs"]["id"], "a");
}

#[test]
fn formatting_is_idempotent_and_keeps_raw_elements_verbatim() {
    let src =
        "<div><pre>  keep\n   <b>this</b>  </pre><script>if (a < b) { x(); }</script><style>p{color:red}</style></div>";
    let once = fmt(src);
    assert!(once.contains("<pre>  keep\n   <b>this</b>  </pre>"), "{once}");
    assert!(once.contains("<script>if (a < b) { x(); }</script>"), "{once}");
    assert_eq!(fmt(&once), once, "formatting twice changes nothing");
}

#[test]
fn names_are_lowercased_attributes_quoted_and_valueless_ones_kept() {
    assert_eq!(
        fmt("<INPUT Type=Text DISABLED value='a\"b'>"),
        "<input type=\"Text\" disabled=\"\" value=\"a&quot;b\">\n"
    );
}

#[test]
fn comments_and_blank_text_are_handled() {
    assert_eq!(fmt("<ul>\n  <!-- c -->\n  <li>a</li>\n</ul>"), "<ul>\n  <!-- c -->\n  <li>a</li>\n</ul>\n");
    assert_eq!(fmt("   \n\t "), "");
    assert_eq!(fmt(""), "");
}

#[test]
fn optional_end_tags_produce_a_sane_tree() {
    assert_eq!(fmt("<ul><li>a<li>b</ul>"), "<ul>\n  <li>a</li>\n  <li>b</li>\n</ul>\n");
}

#[test]
fn entities_are_kept_in_the_formatted_text_and_decoded_in_the_preview() {
    assert_eq!(fmt("<p>a &amp; b &lt; c</p>"), "<p>a &amp; b &lt; c</p>\n", "the source spelling survives formatting");
    let Preview::Tree(v) = HtmlFormat.preview("<p title=\"x &quot;y&quot;\">a &amp; b &#65;&#x42;</p>").unwrap() else {
        panic!()
    };
    assert_eq!(v[0]["children"][0], "a & b AB");
    assert_eq!(v[0]["attrs"]["title"], "x \"y\"");
}

#[test]
fn entity_decoding_edge_cases() {
    assert_eq!(decode_entities("plain"), "plain");
    assert_eq!(decode_entities("&amp;&lt;&gt;&quot;&apos;&nbsp;&copy;"), "&<>\"'\u{a0}©");
    assert_eq!(decode_entities("&unknown; & &#xZZ; &#; &#99999999999; &"), "&unknown; & &#xZZ; &#; &#99999999999; &");
    assert_eq!(decode_entities("&#128512;"), "😀");
    assert_eq!(decode_entities("&amp"), "&amp", "no semicolon: left alone");
    assert_eq!(decode_entities("a&b;c"), "a&b;c");
    assert_eq!(decode_entities("&éééééé; &amp;"), "&éééééé; &");
}

#[test]
fn deep_nesting_is_an_error_not_a_crash_even_on_a_tiny_stack() {
    let deep = "<div>".repeat(200_000);
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || (HtmlFormat.format(&deep).is_err(), HtmlFormat.preview(&deep).is_err()))
        .unwrap();
    assert_eq!(handle.join().unwrap(), (true, true));
    let err = HtmlFormat.format(&"<i>".repeat(1000)).unwrap_err();
    assert!(err.message.contains("nested"), "{}", err.message);
}

#[test]
fn legitimate_deep_documents_format_within_a_small_stack_and_linear_output() {
    let depth = 200;
    let src = format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
    let out = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || HtmlFormat.format(&src).unwrap())
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(out.lines().count(), 2 * depth - 1, "the innermost div holds only text and stays on one line");
    assert!(out.len() < depth * depth * 4 + 4096, "indentation is the only super-linear part: {} bytes", out.len());
}

#[test]
fn hostile_markup_never_panics() {
    for src in [
        "<",
        "<a",
        "<a b",
        "<a b=",
        "<a b='",
        "</",
        "</a",
        "<!--",
        "<!-",
        "<!doctype",
        "<?x",
        "<script>",
        "<title>",
        "<<<>>>",
        "<a<b>",
        "<p/>/>",
        "&",
        "&#",
        "<a =>",
        "\0<\0>\0",
        "<é日本😀 ç=ñ>é</é日本😀>",
        "<table><td><tr></table></td>",
        "</p></p></p>",
        "<br></br>",
    ] {
        let _ = HtmlFormat.format(src);
        let _ = HtmlFormat.preview(src);
        assert!(HtmlFormat.validate(src).is_ok() || HtmlFormat.validate(src).is_err());
    }
}

#[test]
fn identity_and_limits() {
    assert_eq!((HtmlFormat.id(), HtmlFormat.name()), ("html", "HTML"));
    assert!(HtmlFormat.extensions().contains(&"htm"));
    let l = HtmlFormat.limits();
    assert!(l.max_format_bytes >= l.max_preview_bytes && l.max_preview_bytes >= 64 * 1024);
}

#[test]
fn format_to_streams_with_exact_parity_to_format() {
    let samples = [
        "<!DOCTYPE HTML><HTML><HEAD><TITLE>Hi</TITLE></HEAD><BODY><DIV Class='a\"b' DATA-X=1><P>one   two</P><BR><PRE>  raw\n  text </PRE><SCRIPT>x < y</SCRIPT><!-- note --></DIV></BODY></HTML>",
        "<DIV><SPAN>é日本😀</SPAN><INPUT Type=Text DISABLED></DIV>",
        "<ul><li>a<li>b</ul>",
        "",
        "   \n\t ",
    ];
    for src in samples {
        let expected = HtmlFormat.format(src).unwrap();
        let mut streamed = String::new();
        HtmlFormat.format_to(src, &mut streamed).unwrap();
        assert_eq!(streamed, expected, "src={src:?}");
    }

    // Write failure propagates cleanly as a FormatResult error.
    struct FailSink;
    impl std::fmt::Write for FailSink {
        fn write_str(&mut self, _: &str) -> std::fmt::Result {
            Err(std::fmt::Error)
        }
    }
    assert!(HtmlFormat.format_to("<p>x</p>", &mut FailSink).is_err());
}
