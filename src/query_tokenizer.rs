/*
Simple query tokenizer (compare to tantivy's QueryParser)

SUPPORT:
  * double quoted phrase with optional slop: "foo bar" or "foo bar"~3
  * fuzzy operator with optional distance:  word~ or word~3  (Lucene syntax, but distance instead of similarity)
  * regex detection in word or phrase
  * occurence operator:  +word or -word

NO SUPPORT:
  * boolean operators
  * bracketed expression
  * nested terms in phrase
  * range,set,date terms
*/

use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub enum TokenOccur {
    Default,
    Must,
    MustNot,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Simple,
    Regex,
    Fuzzy,
    Phrase,
    RegexPhrase,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token<'a> {
    //NOT enum! for code brievity
    pub kind: TokenKind, //discriminator
    pub occur: TokenOccur,
    pub field: Option<&'a str>,
    pub text: &'a str,
    pub dist: Option<u32>, // slop | distance
}

lazy_static! {
    static ref FIELD_RE: Regex = {
      Regex::new(r"^([a-z]+):").unwrap() // field:query
    };
    static ref PHRASE_RE: Regex = {
        Regex::new("^\"([^\"]+\\s[^\"]+)\"(?:~([0-9]+))?").unwrap() // "foo bar" | "foo bar"~slop !!! at least two words
    };
    static ref REGEX_RE: Regex = {
        Regex::new(r"(\S[*+?{])|[\[|]").unwrap() //  fo.* | fo[0-9]+ | foo? | fo{2} | f[ou] | f(o|u)
    };
    static ref FUZZY_RE: Regex = {
        Regex::new(r"^(\S+)~([0-9]+)?").unwrap() // woord~ | woord~1
    };
}

pub struct Tokenizer<'a> {
    s: &'a str,
}

impl<'a> Tokenizer<'a> {
    pub fn parse(s: &'a str) -> Tokenizer<'a> {
        Tokenizer { s }
    }
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Token<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        self.s = self.s.trim_start();
        let occur = match self.s.chars().next() {
            Some('+') => {
                self.s = &self.s[1..];
                TokenOccur::Must
            }
            Some('-') => {
                self.s = &self.s[1..];
                TokenOccur::MustNot
            }
            _ => TokenOccur::Default,
        };
        if self.s.is_empty() {
            return None;
        }
        // field:
        let field: Option<&str> = match FIELD_RE.captures(self.s) {
            Some(m) => {
                let p = m.get(0).unwrap().as_str(); //total
                let f = m.get(1).unwrap().as_str(); //field
                self.s = &self.s[p.len()..];
                Some(f)
            }
            None => None,
        };
        let result;
        if let Some(m) = PHRASE_RE.captures(self.s) {
            // "phrase"
            let p = m.get(0).unwrap().as_str(); //total
            let text = m.get(1).unwrap().as_str(); //phrase
            self.s = &self.s[p.len()..];
            //slop
            let dist = m.get(2).and_then(|v| v.as_str().parse::<u32>().ok());
            result = match REGEX_RE.is_match(text) {
                true => Token {
                    kind: TokenKind::RegexPhrase,
                    occur,
                    field,
                    text,
                    dist,
                },
                false => Token {
                    kind: TokenKind::Phrase,
                    occur,
                    field,
                    text,
                    dist,
                },
            };
        } else {
            let text;
            (text, self.s) = match self.s.split_once(char::is_whitespace) {
                Some((a, b)) => (a, b),
                None => (self.s, &self.s[0..0]),
            };
            let text = text.trim_matches('"');
            if let Some(m) = FUZZY_RE.captures(text) {
                // woord# | woord#1
                let text = m.get(1).unwrap().as_str(); //woord
                let dist = m.get(2).and_then(|v| v.as_str().parse::<u32>().ok()); //distance
                result = Token {
                    kind: TokenKind::Fuzzy,
                    occur,
                    field,
                    text,
                    dist,
                };
            } else {
                let dist = None;
                result = match REGEX_RE.is_match(text) {
                    true => Token {
                        kind: TokenKind::Regex,
                        occur,
                        field,
                        text,
                        dist,
                    },
                    false => Token {
                        kind: TokenKind::Simple,
                        occur,
                        field,
                        text,
                        dist,
                    },
                }
            };
        }
        Some(result)
    }
}

#[test]
#[rustfmt::skip]
fn test_tokenizer() {
    let mut i = Tokenizer::parse("");
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("a b");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"b", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("\"a b c\"");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:None, text:"a b c", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("\"a b\" c");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:None, text:"a b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"c", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("a \"b\" c");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text: "c", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("a \"b c\"");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:None, text:"b c", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("a b \"c d\"~2");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:None, text:"c d", dist:Some(2)}));
    assert_eq!(i.next(), None);

    //occurs
    let mut i = Tokenizer::parse("a +b -c");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Must, field:None, text:"b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::MustNot, field:None, text:"c", dist:None}));
    assert_eq!(i.next(), None);

    //with field name
    let mut i = Tokenizer::parse("foo:a bar:b c");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:Some("foo"), text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:Some("bar"), text:"b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"c", dist:None }));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("foo:\"a b\" c");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:Some("foo"), text:"a b", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"c", dist:None}));
    assert_eq!(i.next(), None);

    let mut i = Tokenizer::parse("a bar:\"b c\"");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Simple, occur:TokenOccur::Default, field:None, text:"a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Phrase, occur:TokenOccur::Default, field:Some("bar"), text:"b c", dist:None}));
    assert_eq!(i.next(), None);

    //regexes
    let mut i = Tokenizer::parse("ab+a foo:a[bc]{2}");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Regex, occur:TokenOccur::Default, field:None, text:"ab+a", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Regex, occur:TokenOccur::Default, field:Some("foo"), text:"a[bc]{2}", dist:None}));
    assert_eq!(i.next(), None);

    //fuzzy
    let mut i = Tokenizer::parse("abc~ bar:xyz~2");
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Fuzzy, occur:TokenOccur::Default, field:None, text:"abc", dist:None}));
    assert_eq!(i.next(), Some(Token{kind:TokenKind::Fuzzy, occur:TokenOccur::Default, field:Some("bar"), text:"xyz", dist:Some(2)}));
    assert_eq!(i.next(), None);
}
