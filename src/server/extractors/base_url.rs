//! Resolve the same proxy and request authorities for settings and TripIt.
use axum::{
    extract::FromRequestParts,
    http::{StatusCode, header, request::Parts, uri::Authority},
};
use std::future::{Future, ready};

pub(crate) struct BaseUrl(pub(crate) String);

impl<S: Send + Sync> FromRequestParts<S> for BaseUrl {
    type Rejection = (StatusCode, &'static str);

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        ready(Self::resolve(parts))
    }
}

impl BaseUrl {
    fn resolve(parts: &Parts) -> Result<Self, (StatusCode, &'static str)> {
        let header_value = |name| parts.headers.get(name)?.to_str().ok();
        // Keep the precedence of the former axum-extra Host extractor.
        let forwarded = header_value("forwarded")
            .and_then(|value| value.split(',').next())
            .and_then(|first| {
                first.split(';').find_map(|field| {
                    let (name, value) = field.split_once('=')?;
                    name.trim()
                        .eq_ignore_ascii_case("host")
                        .then(|| value.trim().trim_matches('"'))
                })
            });
        let host = forwarded
            .or_else(|| header_value("x-forwarded-host"))
            .or_else(|| header_value(header::HOST.as_str()))
            .or_else(|| parts.uri.authority().map(Authority::as_str))
            .ok_or((StatusCode::BAD_REQUEST, "No host found in request"))?;
        let authority = host
            .parse::<Authority>()
            .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid request host"))?;
        if host.contains('@') {
            return Err((StatusCode::BAD_REQUEST, "Invalid request host"));
        }
        let scheme = match authority.host() {
            "localhost" | "127.0.0.1" => "http",
            _ => "https",
        };
        Ok(Self(format!("{scheme}://{authority}")))
    }
}

#[cfg(test)]
mod tests {
    use super::BaseUrl;
    use axum::{
        extract::FromRequestParts,
        http::{Request, StatusCode},
    };

    #[tokio::test]
    async fn resolves_proxy_host_before_local_host_and_falls_back_to_authority() {
        for (request, expected) in [
            (
                Request::get("/").header("host", "localhost:3000"),
                "http://localhost:3000",
            ),
            (
                Request::get("https://travel.example/path"),
                "https://travel.example",
            ),
            (
                Request::get("/")
                    .header("host", "localhost")
                    .header("x-forwarded-host", "travel.example"),
                "https://travel.example",
            ),
            (
                Request::get("/")
                    .header(
                        "forwarded",
                        r#"for=192.0.2.1;host="travel.example:8443", host=other"#,
                    )
                    .header("x-forwarded-host", "localhost"),
                "https://travel.example:8443",
            ),
        ] {
            let (mut parts, ()) = request.body(()).expect("request").into_parts();
            assert_eq!(
                BaseUrl::from_request_parts(&mut parts, &())
                    .await
                    .expect("base URL")
                    .0,
                expected
            );
        }
        let (parts, ()) = Request::get("/").body(()).expect("request").into_parts();
        assert_eq!(
            BaseUrl::resolve(&parts).err().expect("missing host").0,
            StatusCode::BAD_REQUEST
        );
    }
}
