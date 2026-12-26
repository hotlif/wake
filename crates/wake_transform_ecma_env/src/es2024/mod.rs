// Restrict set algebra to positive ASCII literals and ranges. Case folding
// before intersection/subtraction needs Unicode data, so reject /iv algebra.
pub(crate) fn ascii_set(input: &mut std::str::Chars<'_>, depth: u8) -> Option<u128> {
    if depth > 32 {
        return None;
    }
    let mut set = 0;
    let mut op = None;
    loop {
        let ch = input.next()?;
        if ch == ']' {
            return Some(set);
        }
        if matches!(ch, '&' | '-') && input.clone().next() == Some(ch) {
            input.next();
            op = Some(ch);
            continue;
        }
        let item = if ch == '[' {
            ascii_set(input, depth + 1)?
        } else {
            if !ch.is_ascii_alphanumeric() && ch != '_' {
                return None;
            }
            let mut end = ch;
            if input.as_str().starts_with('-') && !input.as_str().starts_with("--") {
                input.next();
                end = input.next()?;
                if !end.is_ascii_alphanumeric() || end < ch {
                    return None;
                }
            }
            let mut bits = 0;
            for c in ch as u8..=end as u8 {
                bits |= 1u128 << c
            }
            bits
        };
        set = match op.take() {
            Some('&') => set & item,
            Some('-') => set & !item,
            _ => set | item,
        };
    }
}
