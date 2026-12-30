//! Minimal XML element tree used by the HunterCamp profile parsers.
//!
//! The crate deliberately has no XML dependency: the vendor files are small, flat
//! configuration documents and only element names, attributes and direct children matter.
//! Comments, processing instructions, declarations and CDATA sections are skipped; text
//! nodes are ignored. Malformed input yields `Err` instead of a partial tree.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XmlElement {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<XmlElement>,
}

impl XmlElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn child(&self, name: &str) -> Option<&XmlElement> {
        self.children.iter().find(|child| child.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlElement> {
        self.children.iter().filter(move |child| child.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XmlError;

type Result<T> = std::result::Result<T, XmlError>;

pub(crate) fn parse(input: &str) -> Result<XmlElement> {
    let mut parser = Parser {
        input,
        position: 0,
    };
    parser.skip_prolog();
    let root = parser.parse_element()?;
    parser.skip_prolog();
    if parser.position != parser.input.len() {
        return Err(XmlError);
    }
    Ok(root)
}

struct Parser<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.input[self.position..]
    }

    fn starts_with(&self, text: &str) -> bool {
        self.rest().starts_with(text)
    }

    fn advance(&mut self, count: usize) {
        self.position += count;
    }

    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() {
                self.advance(ch.len_utf8());
            } else {
                break;
            }
        }
    }

    fn skip_prolog(&mut self) {
        loop {
            self.skip_whitespace();
            if self.starts_with("<?") {
                self.skip_until("?>");
            } else if self.starts_with("<!--") {
                self.skip_until("-->");
            } else if self.starts_with("<!DOCTYPE") || self.starts_with("<!doctype") {
                self.skip_declaration();
            } else if self.starts_with("\u{feff}") {
                self.advance('\u{feff}'.len_utf8());
            } else {
                break;
            }
        }
    }

    fn skip_until(&mut self, terminator: &str) {
        if let Some(offset) = self.rest().find(terminator) {
            self.advance(offset + terminator.len());
        } else {
            self.position = self.input.len();
        }
    }

    fn skip_declaration(&mut self) {
        if let Some(offset) = self.rest().find('>') {
            self.advance(offset + 1);
        } else {
            self.position = self.input.len();
        }
    }

    fn parse_name(&mut self) -> Result<String> {
        let start = self.position;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() || matches!(ch, '/' | '>' | '=' | '<' | '"' | '\'') {
                break;
            }
            self.advance(ch.len_utf8());
        }
        if self.position == start {
            return Err(XmlError);
        }
        Ok(self.input[start..self.position].to_string())
    }

    fn parse_element(&mut self) -> Result<XmlElement> {
        if !self.starts_with("<") || self.starts_with("</") || self.starts_with("<!") || self.starts_with("<?") {
            return Err(XmlError);
        }
        self.advance(1);
        let name = self.parse_name()?;
        let mut attributes = Vec::new();
        let self_closing;
        loop {
            self.skip_whitespace();
            if self.starts_with("/>") {
                self.advance(2);
                self_closing = true;
                break;
            }
            if self.starts_with(">") {
                self.advance(1);
                self_closing = false;
                break;
            }
            if self.position >= self.input.len() {
                return Err(XmlError);
            }
            let attribute_name = self.parse_name()?;
            self.skip_whitespace();
            if !self.starts_with("=") {
                return Err(XmlError);
            }
            self.advance(1);
            self.skip_whitespace();
            let quote = self.rest().chars().next().ok_or(XmlError)?;
            if quote != '"' && quote != '\'' {
                return Err(XmlError);
            }
            self.advance(1);
            let value_start = self.position;
            let Some(offset) = self.rest().find(quote) else {
                return Err(XmlError);
            };
            let raw_value = &self.input[value_start..value_start + offset];
            let value = decode_entities(raw_value);
            self.advance(offset + 1);
            if attributes.iter().any(|(existing, _)| existing == &attribute_name) {
                return Err(XmlError);
            }
            attributes.push((attribute_name, value));
        }

        let mut children = Vec::new();
        if !self_closing {
            loop {
                // Skip text and comments between children.
                loop {
                    let before = self.position;
                    if let Some(offset) = self.rest().find('<') {
                        self.advance(offset);
                    } else {
                        return Err(XmlError);
                    }
                    if self.starts_with("<!--") {
                        self.skip_until("-->");
                        continue;
                    }
                    if self.starts_with("<?") {
                        self.skip_until("?>");
                        continue;
                    }
                    if self.starts_with("<![CDATA[") {
                        self.skip_until("]]>");
                        continue;
                    }
                    if self.starts_with("<!") {
                        self.skip_declaration();
                        continue;
                    }
                    if self.position == before && !self.starts_with("<") {
                        return Err(XmlError);
                    }
                    break;
                }

                if self.starts_with("</") {
                    self.advance(2);
                    let closing = self.parse_name()?;
                    self.skip_whitespace();
                    if !self.starts_with(">") || closing != name {
                        return Err(XmlError);
                    }
                    self.advance(1);
                    break;
                }
                children.push(self.parse_element()?);
            }
        }

        Ok(XmlElement {
            name,
            attributes,
            children,
        })
    }
}

fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(semicolon) = rest.find(';') else {
            output.push_str(rest);
            return output;
        };
        let entity = &rest[1..semicolon];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(ch) => {
                output.push(ch);
                rest = &rest[semicolon + 1..];
            }
            None => {
                output.push('&');
                rest = &rest[1..];
            }
        }
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_root_children_and_attributes() {
        let root = parse(
            "<?xml version=\"1.0\"?>\n<!-- comment -->\n<Root A=\"1\" B='two'>\n  <Child Name=\"x\" />\n  <Child Name=\"y\">text</Child>\n</Root>",
        )
        .unwrap();
        assert_eq!(root.name, "Root");
        assert_eq!(root.attr("A"), Some("1"));
        assert_eq!(root.attr("B"), Some("two"));
        let children: Vec<_> = root.children_named("Child").collect();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].attr("Name"), Some("x"));
        assert_eq!(children[1].attr("Name"), Some("y"));
    }

    #[test]
    fn decodes_entities_and_handles_cdata() {
        let root = parse("<Root value=\"a&amp;b&#65;&#x42;\"><Child><![CDATA[<ignored>]]></Child></Root>").unwrap();
        assert_eq!(root.attr("value"), Some("a&bAB"));
        assert!(root.child("Child").is_some());
    }

    #[test]
    fn rejects_malformed_documents() {
        assert!(parse("<Root><Child></Root>").is_err());
        assert!(parse("<Root>").is_err());
        assert!(parse("<Root A=\"1\" A=\"2\" />").is_err());
        assert!(parse("not xml").is_err());
    }
}
