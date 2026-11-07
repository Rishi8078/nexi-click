//! Desktop pairing page (`/host`), reusing the original design. The QR code is inline SVG.

use crate::lan::LanInfo;
use qrcodegen::{QrCode, QrCodeEcc};

const TEMPLATE: &str = include_str!("../host/host.html");

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// JSON string literal that is also safe inside a `<script>` element.
fn js_str(s: &str) -> String {
    serde_json::Value::from(s)
        .to_string()
        .replace('<', "\\u003c")
}

pub fn qr_svg(text: &str) -> String {
    let qr = match QrCode::encode_text(text, QrCodeEcc::Medium) {
        Ok(q) => q,
        Err(_) => return String::new(),
    };
    let border = 2;
    let size = qr.size();
    let dim = size + border * 2;
    let mut path = String::new();
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + border, y + border));
            }
        }
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {dim} {dim}" shape-rendering="crispEdges" role="img" aria-label="QR code"><rect width="100%" height="100%" fill="#ffffff"/><path d="{path}" fill="#0a0e1a"/></svg>"##
    )
}

pub fn render(code: &str, controller_url: &str, pairing_url: &str, lan: &LanInfo) -> String {
    let choices: String = lan
        .addresses
        .iter()
        .map(|a| {
            let checked = lan.manual && lan.address == a.address;
            format!(
                "\n              <label class=\"network-option\">\n                <input type=\"radio\" name=\"network\" value=\"{v}\" aria-checked=\"{checked}\" {c} />\n                <span>{n} ({v})</span>\n              </label>",
                v = escape(&a.address),
                n = escape(&a.name),
                c = if checked { "checked" } else { "" },
            )
        })
        .collect();
    let auto = if lan.manual {
        r#"aria-checked="false""#
    } else {
        r#"aria-checked="true" checked"#
    };
    TEMPLATE
        .replace("{{AUTO_CHECKED}}", auto)
        .replace("{{NETWORK_CHOICES}}", &choices)
        .replace("{{QR_SVG}}", &qr_svg(pairing_url))
        .replace("{{PAIR_CODE}}", &escape(code))
        .replace("{{CONTROLLER_URL_JSON}}", &js_str(controller_url))
        .replace("{{CONTROLLER_URL}}", &escape(controller_url))
        .replace(
            "{{MODE_JSON}}",
            &js_str(if lan.manual { "manual" } else { "automatic" }),
        )
        .replace("{{ADDRESS_JSON}}", &js_str(&lan.address))
}
