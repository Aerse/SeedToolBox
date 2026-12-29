//! Colour parsing, HSL conversion and WCAG contrast.

pub type Rgb = [u8; 3];

fn numbers(text: &str) -> Vec<(f64, bool)> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let negative = rest[..start].ends_with('-');
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(tail.len());
        if let Ok(value) = tail[..end].parse::<f64>() {
            let value = if negative { -value } else { value };
            found.push((value, tail[end..].starts_with('%')));
        }
        rest = &tail[end..];
    }
    found
}

/// Accepts #RGB, #RRGGBB, #AARRGGBB (with or without #), rgb(), hsl() and "r,g,b".
pub fn parse(text: &str) -> Option<Rgb> {
    let s = text.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let found = numbers(&s);
    let byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    if s.starts_with("hsl") {
        let [h, sat, light] = found.get(..3)?.try_into().ok()?;
        // "50%" and "50" are percentages, "0.5" a fraction.
        let fraction = |(v, percent): (f64, bool)| {
            let v = if percent || v > 1.0 { v / 100.0 } else { v };
            v.clamp(0.0, 1.0)
        };
        return Some(from_hsl(h.0, fraction(sat), fraction(light)));
    }
    if s.starts_with("rgb") || s.contains(',') || (s.contains(' ') && found.len() == 3) {
        let [r, g, b] = found.get(..3)?.try_into().ok()?;
        return Some([byte(r.0), byte(g.0), byte(b.0)]);
    }
    let mut hex = s.trim_start_matches('#');
    hex = hex.strip_prefix("0x").unwrap_or(hex);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        8 => hex[2..].into(),
        6 => hex.into(),
        _ => return None,
    };
    let v = u32::from_str_radix(&full, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

pub fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn rgb([r, g, b]: Rgb) -> String {
    format!("rgb({r}, {g}, {b})")
}

pub fn hsl(color: Rgb) -> String {
    let (h, s, l) = to_hsl(color);
    format!(
        "hsl({}, {}%, {}%)",
        h.round(),
        (s * 100.0).round(),
        (l * 100.0).round()
    )
}

/// `format` is the old settings value: 0 HEX, 1 RGB, 2 HSL.
pub fn format(color: Rgb, format: u8) -> String {
    match format {
        1 => rgb(color),
        2 => hsl(color),
        _ => hex(color),
    }
}

pub fn to_hsl([r, g, b]: Rgb) -> (f64, f64, f64) {
    let [r, g, b] = [r, g, b].map(|v| f64::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d) % 6.0
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (if h < 0.0 { h + 360.0 } else { h }, s, l)
}

pub fn from_hsl(h: f64, s: f64, l: f64) -> Rgb {
    let h = h.rem_euclid(360.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h / 60.0 % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// WCAG 2 relative luminance.
pub fn luminance(color: Rgb) -> f64 {
    let [r, g, b] = color.map(|v| {
        let s = f64::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_converts_and_contrasts() {
        use super::{contrast, hex, hsl, parse};
        for text in [
            "#f80",
            "FF8800",
            "#80FF8800",
            "0xff8800",
            "rgb(255, 136, 0)",
        ] {
            assert_eq!(parse(text), Some([255, 136, 0]), "{text}");
        }
        assert_eq!(parse("255 136 0"), Some([255, 136, 0]));
        assert_eq!(parse("hsl(32, 100%, 50%)"), Some([255, 136, 0]));
        assert_eq!(parse("zzz"), None);
        assert_eq!(parse("12345"), None);
        assert_eq!(hex([1, 2, 255]), "#0102FF");
        assert_eq!(hsl([255, 136, 0]), "hsl(32, 100%, 50%)");
        assert!((contrast([0; 3], [255; 3]) - 21.0).abs() < 0.01);
    }
}
