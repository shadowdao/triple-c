//! What EC2 answers, as a tree. Lists of `<item>` are in lists of `<item>`: whatever is read
//! here is a direct part of what it is asked for, so that nothing is ever taken for a part of
//! something else, such as the tags of one instance for those of another.

use roxmltree::{Document, Node, ParsingOptions};

/// The most elements and texts of an answer: some times what a full page has.
const MOST_NODES: u32 = 250_000;

/// It is not as it should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Odd;

pub(super) struct Answer<'a>(Document<'a>);

impl<'a> Answer<'a> {
    /// Nothing that brings a DTD: it can make a short text long.
    pub fn parse(text: &'a str) -> Result<Answer<'a>, Odd> {
        let options = ParsingOptions {
            allow_dtd: false,
            nodes_limit: MOST_NODES,
            entity_resolver: None,
        };
        let document = Document::parse_with_options(text, options);
        document.map(Answer).map_err(|_| Odd)
    }

    /// All of it, if it is called this.
    pub fn root(&self, name: &str) -> Result<Part<'_>, Odd> {
        let root = Part(self.0.root_element());
        if root.is(name) {
            Ok(root)
        } else {
            Err(Odd)
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Part<'a>(Node<'a, 'a>);

impl<'a> Part<'a> {
    fn is(self, name: &str) -> bool {
        self.0.tag_name().name() == name
    }

    /// The part with this name. More than one is no answer to which it is.
    pub fn may(self, name: &str) -> Result<Option<Part<'a>>, Odd> {
        let mut found = self.0.children().map(Part);
        let mut found = found.by_ref().filter(|part| part.is(name));
        let first = found.next();
        if found.next().is_some() {
            return Err(Odd);
        }
        Ok(first)
    }

    pub fn must(self, name: &str) -> Result<Part<'a>, Odd> {
        self.may(name)?.ok_or(Odd)
    }

    /// What is in the list that this is.
    pub fn items(self) -> Result<Vec<Part<'a>>, Odd> {
        let all = self.0.children().filter(Node::is_element).map(Part);
        all.map(|part| if part.is("item") { Ok(part) } else { Err(Odd) })
            .collect()
    }

    /// What is in the list with this name, which may be left out if it is empty.
    pub fn items_of(self, name: &str) -> Result<Vec<Part<'a>>, Odd> {
        self.may(name)?.map_or(Ok(Vec::new()), Part::items)
    }

    /// All of the text of the part with this name. A comment in it would end it too early.
    pub fn text(self, name: &str) -> Result<Option<String>, Odd> {
        let Some(part) = self.may(name)? else {
            return Ok(None);
        };
        let texts = part.0.children();
        let texts = texts.map(|node| match node.is_text() {
            true => node.text().ok_or(Odd),
            false => Err(Odd),
        });
        texts.collect::<Result<String, Odd>>().map(Some)
    }

    /// The same, where it has to be there and `read` has to understand it.
    pub fn read<T>(self, name: &str, read: impl Fn(&str) -> Option<T>) -> Result<T, Odd> {
        read(&self.text(name)?.ok_or(Odd)?).ok_or(Odd)
    }
}

/// The code and the message of a refusal.
pub(super) fn refusal(text: &str) -> Result<(String, String), Odd> {
    let answer = Answer::parse(text)?;
    let errors = answer.root("Response")?.must("Errors")?;
    let error = errors.must("Error")?;
    let code = error.text("Code")?.ok_or(Odd)?;
    Ok((code, error.text("Message")?.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn odd(text: &str) -> bool {
        Answer::parse(text).is_err()
    }

    #[test]
    fn only_direct_parts_are_found_and_only_one_of_a_name() {
        let text = "<R xmlns='http://ec2.amazonaws.com/doc/2016-11-15/'><in><id>a</id></in>\
                    <two/><two/><list><item><id>b</id></item> <item/></list>\
                    <mixed><item/><other/></mixed></R>";
        let answer = Answer::parse(text).unwrap();
        assert!(answer.root("Other").is_err());
        let root = answer.root("R").unwrap();
        assert_eq!(root.text("id"), Ok(None));
        assert_eq!(root.must("in").unwrap().text("id"), Ok(Some("a".into())));
        assert!(root.may("two").is_err());
        let list = root.items_of("list").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].text("id"), Ok(Some("b".into())));
        assert_eq!(list[1].text("id"), Ok(None));
        assert!(root.items_of("mixed").is_err());
        assert!(root.items_of("none").unwrap().is_empty());
    }

    #[test]
    fn a_text_is_whole_or_none() {
        let text = "<R><a>x&amp;<![CDATA[<y>]]></a><b>x<!-- -->y</b><c>x<d/></c><e/></R>";
        let answer = Answer::parse(text).unwrap();
        let root = answer.root("R").unwrap();
        assert_eq!(root.text("a"), Ok(Some("x&<y>".into())));
        assert_eq!(root.text("b"), Err(Odd));
        assert_eq!(root.text("c"), Err(Odd));
        assert_eq!(root.text("e"), Ok(Some(String::new())));
    }

    #[test]
    fn what_could_grow_or_never_end_is_not_read() {
        assert!(odd("<!DOCTYPE R><R/>"));
        assert!(odd("<!DOCTYPE R [<!ENTITY a 'aaaa'>]><R>&a;</R>"));
        assert!(odd("<R>&a;</R>"));
        assert!(odd("<R><a></R>"));
        assert!(odd(""));
        let many = MOST_NODES as usize;
        assert!(odd(&format!("<R>{}</R>", "<a/>".repeat(many))));
        // Deep ones, too, end without taking all of the stack.
        assert!(odd(&"<a>".repeat(many + 1)));
        let deep = many / 2;
        let deep = format!("{}{}", "<a>".repeat(deep), "</a>".repeat(deep));
        assert!(!odd(&deep));
    }

    #[test]
    fn a_refusal_is_read_as_aws_shows_it() {
        let text = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Response><Errors><Error>\
                    <Code>InvalidInstanceID.NotFound</Code><Message>The instance ID \
                    'i-1a2b3c4d' does not exist</Message></Error></Errors>\
                    <RequestID>ea966190-f9aa-478e-9ede-example</RequestID></Response>";
        let (code, message) = refusal(text).unwrap();
        assert_eq!(code, "InvalidInstanceID.NotFound");
        assert_eq!(message, "The instance ID 'i-1a2b3c4d' does not exist");
        assert!(refusal("<html><body>502</body></html>").is_err());
    }
}
