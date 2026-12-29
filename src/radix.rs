//! Number bases, two's complement bit views and IEEE-754 decomposition.

use num_bigint::{BigInt, Sign};

pub const BASES: [u32; 4] = [2, 8, 10, 16];

/// Accepts `_`, spaces, a leading minus and the 0x / 0b prefix.
pub fn parse(text: &str, radix: u32) -> Option<BigInt> {
    let text = text.trim().replace(['_', ' '], "");
    let (negative, mut digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.as_str()),
    };
    let prefix = match radix {
        16 => "0x",
        2 => "0b",
        _ => "",
    };
    if let Some(head) = digits.get(..prefix.len())
        && head.eq_ignore_ascii_case(prefix)
    {
        digits = &digits[prefix.len()..];
    }
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let value = BigInt::parse_bytes(digits.as_bytes(), radix)?;
    Some(if negative { -value } else { value })
}

pub fn format(value: &BigInt, radix: u32) -> String {
    value.to_str_radix(radix).to_ascii_uppercase()
}

pub fn bit_view(value: &BigInt, width: u32) -> String {
    let modulus = BigInt::from(1) << width;
    let half: BigInt = &modulus >> 1;
    if *value >= modulus || *value < -half.clone() {
        return format!(
            "{value} 超出 {width} 位能表示的范围（有符号 {} ~ {}，无符号 0 ~ {}）",
            -half.clone(),
            &half - 1,
            &modulus - 1
        );
    }
    let raw = if value.sign() == Sign::Minus {
        value + &modulus
    } else {
        value.clone()
    };
    let signed = if raw >= half {
        &raw - &modulus
    } else {
        raw.clone()
    };
    let binary = format!("{:0>w$}", format(&raw, 2), w = width as usize);
    let mut out = format!(
        "补码（{width} 位）  0x{:0>w$}\n有符号        {signed}\n无符号        {raw}\n置位个数      {}\n\n",
        format(&raw, 16),
        binary.matches('1').count(),
        w = width as usize / 4,
    );
    for i in (0..width).step_by(8) {
        let bits = &binary[i as usize..i as usize + 8];
        out.push_str(&format!(
            "位 {:>2}-{:>2}   {} {}   0x{:02X}\n",
            width - 1 - i,
            width - 8 - i,
            &bits[..4],
            &bits[4..],
            u8::from_str_radix(bits, 2).unwrap_or(0)
        ));
    }
    let low = u64::try_from(&raw).unwrap_or(0);
    match width {
        32 => out.push_str(&format!(
            "\n按 float 解释  {:?}\n",
            f32::from_bits(low as u32)
        )),
        64 => out.push_str(&format!("\n按 double 解释 {:?}\n", f64::from_bits(low))),
        _ => {}
    }
    out
}

/// A decimal number, a named value or a 0x bit pattern.
pub fn float_view(text: &str, single: bool) -> String {
    let text = text.trim();
    let bits = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        match u64::from_str_radix(&hex.replace('_', ""), 16) {
            Ok(b) if !single || b <= u64::from(u32::MAX) => b,
            _ => return "无效的位模式".into(),
        }
    } else {
        let named = if text == "∞" {
            "inf"
        } else if text == "-∞" {
            "-inf"
        } else {
            text
        };
        match named.parse::<f64>() {
            Ok(d) if single => u64::from((d as f32).to_bits()),
            Ok(d) => d.to_bits(),
            Err(_) if text.is_empty() => return String::new(),
            Err(_) => return "请输入数字，如 0.1、-2.5e10、NaN".into(),
        }
    };
    let (exp_bits, frac_bits, bias) = if single {
        (8, 23, 127i64)
    } else {
        (11, 52, 1023)
    };
    let total = exp_bits + frac_bits + 1;
    let binary = format!("{bits:0total$b}");
    let (sign, rest) = binary.split_at(1);
    let (exponent, fraction) = rest.split_at(exp_bits);
    let e = i64::from_str_radix(exponent, 2).unwrap_or(0);
    let zero = !fraction.contains('1');
    let kind = match e {
        0 if zero => "零",
        0 => "非规格化数",
        e if e == (1 << exp_bits) - 1 => {
            if zero {
                "无穷大"
            } else {
                "NaN"
            }
        }
        _ => "规格化数",
    };
    let value = if single {
        format!("{:?}", f32::from_bits(bits as u32))
    } else {
        format!("{:?}", f64::from_bits(bits))
    };
    let real = if e == 0 { 1 - bias } else { e - bias };
    let mut out = format!(
        "实际存储值    {value}\n十六进制      0x{bits:0hex$X}\n二进制        {sign} {exponent} {fraction}\n符号位        {sign}（{}）\n指数          {exponent} = {e}，偏移 {bias}，实际指数 {real}\n尾数          {fraction}\n类型          {kind}",
        if sign == "1" { "负" } else { "正" },
        hex = total / 4,
    );
    if kind.ends_with("规格化数") {
        let lead = u8::from(e != 0);
        out.push_str(&format!(
            "\n公式          (-1)^{sign} × {lead}.尾数 × 2^{real}"
        ));
    }
    out
}
