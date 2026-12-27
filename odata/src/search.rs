//! `$search`: Parser und Uebersetzung in einen `$filter`-Ausdruck.
//!
//! Unterstuetzt sind Woerter, `"Phrasen"`, `AND`/`OR`/`NOT` (nur in
//! Grossbuchstaben) und Klammern. Nebeneinander stehende Begriffe sind
//! UND-verknuepft. Bindung: `NOT` vor `AND` vor `OR`. Ein Operator ohne
//! passenden Begriff gilt als normales Suchwort: Oberflaechen reichen die
//! Eingabe unveraendert durch, `sap OR` soll dort kein Fehler sein.
//!
//! Durch die Uebersetzung in [`Expr`] braucht kein Store eine eigene
//! Suchfunktion; alle verhalten sich wie bei `$filter`.

use crate::query::{BinOp, Expr};

/// Obergrenze fuer die Bestandteile eines Suchausdrucks. Jeder Begriff wird mit
/// jedem durchsuchbaren Feld verglichen, und SQL-Datenbanken begrenzen die Tiefe
/// eines Ausdrucks.
const MAX_TOKENS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub enum SearchExpr {
    /// Wort oder Phrase, Anfuehrungszeichen bereits entfernt.
    Term(String),
    Not(Box<SearchExpr>),
    And(Box<SearchExpr>, Box<SearchExpr>),
    Or(Box<SearchExpr>, Box<SearchExpr>),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Term(String),
    And,
    Or,
    Not,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        let token = match c {
            c if c.is_whitespace() => {
                chars.next();
                continue;
            }
            '(' => {
                chars.next();
                Token::LParen
            }
            ')' => {
                chars.next();
                Token::RParen
            }
            '"' => {
                chars.next();
                Token::Term(phrase(&mut chars)?)
            }
            _ => {
                let mut word = String::new();
                while let Some(c) =
                    chars.next_if(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '"'))
                {
                    word.push(c);
                }
                match word.as_str() {
                    "AND" => Token::And,
                    "OR" => Token::Or,
                    "NOT" => Token::Not,
                    _ => Token::Term(word),
                }
            }
        };
        tokens.push(token);
        if tokens.len() > MAX_TOKENS {
            return Err(format!("mehr als {MAX_TOKENS} Bestandteile"));
        }
    }
    Ok(tokens)
}

/// Macht Operatoren zu Suchwoertern, denen links oder rechts ein Operand fehlt.
fn words_from_dangling_operators(mut tokens: Vec<Token>) -> Vec<Token> {
    for i in 0..tokens.len() {
        let after_operand = i > 0 && matches!(tokens[i - 1], Token::Term(_) | Token::RParen);
        let before_operand = !matches!(tokens.get(i + 1), None | Some(Token::RParen));
        let word = match tokens[i] {
            Token::And if !(after_operand && before_operand) => "AND",
            Token::Or if !(after_operand && before_operand) => "OR",
            Token::Not if !before_operand => "NOT",
            _ => continue,
        };
        tokens[i] = Token::Term(word.into());
    }
    tokens
}

/// Rest einer Phrase nach dem oeffnenden Anfuehrungszeichen. `\"` und `\\` sind
/// maskierte Zeichen.
fn phrase(chars: &mut impl Iterator<Item = char>) -> Result<String, String> {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' if text.trim().is_empty() => return Err("leere Phrase".into()),
            '"' => return Ok(text),
            '\\' => match chars.next() {
                Some(c @ ('"' | '\\')) => text.push(c),
                Some(c) => text.extend(['\\', c]),
                None => break,
            },
            c => text.push(c),
        }
    }
    Err("schliessendes Anfuehrungszeichen fehlt".into())
}

struct Parser {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
}

impl Parser {
    fn or(&mut self) -> Result<SearchExpr, String> {
        let mut left = self.and()?;
        while self.tokens.next_if_eq(&Token::Or).is_some() {
            left = SearchExpr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<SearchExpr, String> {
        let mut left = self.unary()?;
        loop {
            let explicit = self.tokens.next_if_eq(&Token::And).is_some();
            let implicit = matches!(
                self.tokens.peek(),
                Some(Token::Term(_) | Token::Not | Token::LParen)
            );
            if !explicit && !implicit {
                return Ok(left);
            }
            left = SearchExpr::And(Box::new(left), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<SearchExpr, String> {
        match self.tokens.next() {
            Some(Token::Term(text)) => Ok(SearchExpr::Term(text)),
            Some(Token::Not) => Ok(SearchExpr::Not(Box::new(self.unary()?))),
            Some(Token::LParen) => {
                let inner = self.or()?;
                match self.tokens.next() {
                    Some(Token::RParen) => Ok(inner),
                    _ => Err("schliessende Klammer fehlt".into()),
                }
            }
            Some(Token::RParen) => Err("unerwartete schliessende Klammer".into()),
            Some(Token::And | Token::Or) | None => Err("Suchbegriff fehlt".into()),
        }
    }
}

impl SearchExpr {
    /// `Ok(None)` bei leerer Eingabe: ein geleertes Suchfeld schraenkt nicht ein.
    pub fn parse(input: &str) -> Result<Option<Self>, String> {
        let tokens = words_from_dangling_operators(tokenize(input)?);
        if tokens.is_empty() {
            return Ok(None);
        }
        let mut parser = Parser {
            tokens: tokens.into_iter().peekable(),
        };
        let expr = parser.or()?;
        match parser.tokens.next() {
            None => Ok(Some(expr)),
            Some(_) => Err("unerwartete schliessende Klammer".into()),
        }
    }

    /// Filterausdruck: jeder Begriff muss in mindestens einem der Felder als
    /// Teilstring vorkommen, ohne Beachtung der Gross-/Kleinschreibung.
    pub fn to_filter(&self, fields: &[&str]) -> Expr {
        match self {
            SearchExpr::Term(text) => fields
                .iter()
                .map(|field| field_contains(field, text))
                .reduce(|left, right| binary(BinOp::Or, left, right))
                .unwrap_or(Expr::Bool(false)),
            SearchExpr::Not(inner) => Expr::UnaryNot(Box::new(inner.to_filter(fields))),
            SearchExpr::And(left, right) => {
                binary(BinOp::And, left.to_filter(fields), right.to_filter(fields))
            }
            SearchExpr::Or(left, right) => {
                binary(BinOp::Or, left.to_filter(fields), right.to_filter(fields))
            }
        }
    }
}

fn binary(op: BinOp, left: Expr, right: Expr) -> Expr {
    Expr::BinaryOp {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// Die Pruefung auf `null` haelt den Ausdruck zweiwertig: sonst waere in SQL auch
/// `NOT` ueber einem leeren Feld unbekannt, und der Satz fehlte im Ergebnis.
///
/// `tolower` steht auf beiden Seiten, damit Feld und Suchbegriff mit derselben
/// Funktion der Datenbank umgewandelt werden.
fn field_contains(field: &str, text: &str) -> Expr {
    let lower = |arg| Expr::FunctionCall {
        name: "tolower".into(),
        args: vec![arg],
    };
    let column = Expr::Identifier(field.to_string());
    binary(
        BinOp::And,
        binary(BinOp::Ne, column.clone(), Expr::Null),
        Expr::FunctionCall {
            name: "contains".into(),
            args: vec![lower(column), lower(Expr::String(text.to_string()))],
        },
    )
}

#[cfg(test)]
mod tests;
