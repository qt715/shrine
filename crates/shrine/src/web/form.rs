use axum::body::Bytes;
use axum::extract::{FromRequest, Multipart, Request};
use axum::http::StatusCode;

/// Form fields from either `multipart/form-data` or urlencoded bodies.
/// Keeps duplicate names (stable sends two parts named `score`).
#[derive(Debug, Default)]
pub struct FormFields {
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub struct Field {
    pub name: String,
    pub filename: Option<String>,
    pub data: Bytes,
}

impl FormFields {
    /// First non-file field with this name, as text.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|f| f.name == name && f.filename.is_none()).and_then(|f| std::str::from_utf8(&f.data).ok())
    }

    /// First file part with this name.
    pub fn file(&self, name: &str) -> Option<&Bytes> {
        self.fields.iter().find(|f| f.name == name && f.filename.is_some()).map(|f| &f.data)
    }
}

impl<S: Send + Sync> FromRequest<S> for FormFields {
    type Rejection = (StatusCode, String);

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let content_type = req.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        let bad = |e: String| (StatusCode::BAD_REQUEST, e);
        if content_type.starts_with("multipart/form-data") {
            let mut multipart = Multipart::from_request(req, state).await.map_err(|e| bad(e.to_string()))?;
            let mut fields = Vec::new();
            while let Some(field) = multipart.next_field().await.map_err(|e| bad(e.to_string()))? {
                let name = field.name().unwrap_or_default().to_owned();
                let filename = field.file_name().map(str::to_owned);
                let data = field.bytes().await.map_err(|e| bad(e.to_string()))?;
                fields.push(Field { name, filename, data });
            }
            Ok(Self { fields })
        } else {
            let body = Bytes::from_request(req, state).await.map_err(|e| bad(e.to_string()))?;
            let fields = form_urlencoded_pairs(&body)
                .into_iter()
                .map(|(name, value)| Field { name, filename: None, data: Bytes::from(value) })
                .collect();
            Ok(Self { fields })
        }
    }
}

fn form_urlencoded_pairs(body: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}
