#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextStyle {
    #[default]
    Plain,
    Heading,
    Strong,
    Emphasis,
    Code,
    LinkText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub style: TextStyle,
    pub text: Box<str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextLine {
    pub spans: Vec<TextSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextDocument {
    pub title: Box<str>,
    pub lines: Vec<TextLine>,
    pub truncated: bool,
}

impl TextDocument {
    pub fn empty(title: impl Into<Box<str>>) -> Self {
        Self {
            title: title.into(),
            lines: Vec::new(),
            truncated: false,
        }
    }
}
