//! Rainbow brackets (`editor.rainbowBrackets`): bracket glyphs take a colour by nesting level,
//! carried as `TokenKind::Bracket*` tokens laid over the line's syntax tokens.

use winc_syntax::{Token, TokenKind};

/// Lays bracket tokens over `tokens` (sorted, non-overlapping, positions relative to the drawn
/// characters). `brackets` gives each bracket's position and nesting level, in order; a bracket
/// inside a string or comment token is left alone.
pub(super) fn overlay_brackets(
    tokens: &mut Vec<Token>,
    brackets: impl Iterator<Item = (usize, u32)>,
) {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len() + 8);
    let mut rest = tokens.drain(..).peekable();
    // The part of the current token that is still to be emitted.
    let mut current: Option<Token> = None;
    for (at, level) in brackets {
        // Emit tokens that end before the bracket.
        loop {
            if current.is_none() {
                current = rest.next();
            }
            match current {
                Some(t) if t.end <= at => {
                    out.push(t);
                    current = None;
                }
                _ => break,
            }
        }
        let bracket = Token {
            start: at,
            end: at + 1,
            kind: TokenKind::bracket(level),
        };
        match current {
            Some(t) if t.start <= at => {
                if matches!(t.kind, TokenKind::String | TokenKind::Comment) {
                    continue;
                }
                if t.start < at {
                    out.push(Token { end: at, ..t });
                }
                out.push(bracket);
                current = (t.end > at + 1).then_some(Token { start: at + 1, ..t });
            }
            _ => out.push(bracket),
        }
    }
    out.extend(current);
    out.extend(rest);
    *tokens = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(start: usize, end: usize, kind: TokenKind) -> Token {
        Token { start, end, kind }
    }

    #[test]
    fn splits_tokens_and_skips_strings() {
        // f(a, "(")  -> function 0..1, string 5..8
        let mut tokens = vec![
            tok(0, 1, TokenKind::Function),
            tok(2, 4, TokenKind::Text),
            tok(5, 8, TokenKind::String),
        ];
        overlay_brackets(&mut tokens, [(1, 0), (3, 1), (6, 2), (9, 0)].into_iter());
        assert_eq!(
            tokens,
            vec![
                tok(0, 1, TokenKind::Function),
                tok(1, 2, TokenKind::Bracket0),
                tok(2, 3, TokenKind::Text),
                tok(3, 4, TokenKind::Bracket1),
                tok(5, 8, TokenKind::String),
                tok(9, 10, TokenKind::Bracket0),
            ]
        );
    }
}
