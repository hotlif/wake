/// Resolve local flags, declining folds that require Unicode case tables.
pub(crate) fn local_flags(
    mode: &str,
    flags: &str,
    mut all: bool,
    mut fold: bool,
) -> Option<(bool, bool)> {
    let mut enable = true;
    for c in mode.chars() {
        match c {
            '-' => enable = false,
            's' if !flags.contains('s') => all = enable,
            'i' if !flags.contains('i') && !flags.contains('u') && !flags.contains('v') => {
                fold = enable
            }
            _ => return None,
        }
    }
    Some((all, fold))
}
