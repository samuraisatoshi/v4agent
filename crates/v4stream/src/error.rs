use std::fmt;

#[derive(Debug)]
pub enum StreamError {
    Io(std::io::Error),
    Codec(String),
    Footer(v4proto::FooterError),
    Format(String),
    InvalidArgument(String),
    NotFound(String),
    Http(String),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Codec(msg) => write!(f, "codec error: {msg}"),
            Self::Footer(err) => write!(f, "footer error: {err}"),
            Self::Format(msg) => write!(f, "format error: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Http(msg) => write!(f, "http error: {msg}"),
        }
    }
}

impl std::error::Error for StreamError {}

impl From<std::io::Error> for StreamError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<v4zip_sys::V4ZipError> for StreamError {
    fn from(value: v4zip_sys::V4ZipError) -> Self {
        Self::Codec(value.to_string())
    }
}

impl From<v4proto::FooterError> for StreamError {
    fn from(value: v4proto::FooterError) -> Self {
        Self::Footer(value)
    }
}
