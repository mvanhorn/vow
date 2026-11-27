//! Applying fix edits to source text.

use crate::Span;

/// Why a set of edits could not be applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// Two edits touch the same bytes.
    Overlap(Span, Span),
    /// An edit reaches past the end of the text or splits a character.
    OutOfRange(Span),
}

/// Applies edits to one text. Edits must not overlap; two insertions at the
/// same offset are applied in the order given.
pub fn apply(text: &str, edits: &[(Span, &str)]) -> Result<String, ApplyError> {
    let mut sorted: Vec<(usize, Span, &str)> = edits
        .iter()
        .enumerate()
        .map(|(i, (s, t))| (i, *s, *t))
        .collect();
    sorted.sort_by_key(|(i, s, _)| (s.start, s.end, *i));
    for w in sorted.windows(2) {
        let (a, b) = (w[0].1, w[1].1);
        if b.start < a.end {
            return Err(ApplyError::Overlap(a, b));
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    for (_, span, new) in sorted {
        let (s, e) = (span.start as usize, span.end as usize);
        if e > text.len() || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            return Err(ApplyError::OutOfRange(span));
        }
        out.push_str(&text[at..s]);
        out.push_str(new);
        at = e;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_in_order_and_rejects_overlaps() {
        let t = "let x = 1";
        let r = apply(t, &[(Span::new(0, 3), "var"), (Span::at(9), "0")]).unwrap();
        assert_eq!(r, "var x = 10");
        assert!(matches!(
            apply(t, &[(Span::new(0, 3), "a"), (Span::new(2, 4), "b")]),
            Err(ApplyError::Overlap(..))
        ));
    }
}
