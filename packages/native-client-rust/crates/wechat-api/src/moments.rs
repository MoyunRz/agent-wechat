//! Read-only Moments: paged feed, one post and its cached media bytes.
use super::*;
use wechat_core::{Moment, MomentMediaVariant as CoreMomentMediaVariant, MomentPage, MomentQuery};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .api_route("/v1/accounts/{a}/moments", get(list))
        .api_route("/v1/accounts/{a}/moments/{id}", get(one))
        .api_route(
            "/v1/accounts/{a}/moments/{id}/media/{index}/content",
            get(media_content),
        )
}

/// Filters and paging for the stored Moments feed or one author's album.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MomentsQuery {
    /// Only read posts by this WeChat ID. Omit to read the friend feed.
    #[serde(default)]
    pub author: Option<String>,
    /// Continue below this post ID, taken from the previous page's `next`.
    #[serde(default)]
    pub before: Option<String>,
    /// Number of posts to return, from 1 to 100; defaults to 20.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Which cached copy of a Moments photo or video to return.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
pub enum MomentMediaVariant {
    /// The smaller preview cached by WeChat.
    Thumb,
    /// The full photo or video cached by WeChat.
    #[default]
    Full,
}

/// Options for reading a cached Moments photo or video.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MomentMediaQuery {
    /// Thumbnail or full copy; defaults to `full`.
    #[serde(default)]
    pub variant: MomentMediaVariant,
}

async fn list(
    State(app): State<App>,
    Extension(c): Extension<Claims>,
    Path(a): Path<String>,
    Query(q): Query<MomentsQuery>,
) -> ApiResult<Json<MomentPage>> {
    c.require(Some(&a), "read")?;
    let query = MomentQuery::new(q.author.as_deref(), q.before.as_deref(), q.limit)?;
    Ok(Json(app.core.moments_page(&a, query).await?))
}

async fn one(
    State(app): State<App>,
    Extension(c): Extension<Claims>,
    Path((a, id)): Path<(String, String)>,
) -> ApiResult<Json<Moment>> {
    c.require(Some(&a), "read")?;
    Ok(Json(app.core.moment(&a, &id).await?))
}

async fn media_content(
    State(app): State<App>,
    Extension(c): Extension<Claims>,
    Path((a, id, index)): Path<(String, String, usize)>,
    Query(q): Query<MomentMediaQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    c.require(Some(&a), "media")?;
    let variant = match q.variant {
        MomentMediaVariant::Thumb => CoreMomentMediaVariant::Thumb,
        MomentMediaVariant::Full => CoreMomentMediaVariant::Full,
    };
    let media = app.core.moment_media(&a, &id, index, variant).await?;
    let etag = format!("\"{}\"", media.sha256);
    let response = Response::builder()
        .header("cache-control", "private, no-store")
        .header("etag", &etag);
    if headers
        .get("if-none-match")
        .is_some_and(|value| value.as_bytes() == etag.as_bytes())
    {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(axum::body::Body::empty())
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "invalid_media_response"));
    }
    let bytes = axum::body::Bytes::from(media.bytes);
    response
        .header("content-type", media.content_type)
        .header("content-length", bytes.len())
        .body(axum::body::Body::from(bytes))
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "invalid_media_response"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;

    #[test]
    fn query_defaults_and_validation_match_the_core_contract() {
        let defaults = MomentMediaQuery::default();
        assert_eq!(defaults.variant, MomentMediaVariant::Full);
        let parsed: MomentsQuery =
            serde_json::from_value(json!({"author":"wxid_a","limit":40})).unwrap();
        assert_eq!(parsed.author.as_deref(), Some("wxid_a"));
        assert_eq!(parsed.limit, Some(40));
        assert!(parsed.before.is_none());
        assert!(serde_json::from_value::<MomentsQuery>(json!({"unknown":1})).is_err());
        assert!(serde_json::from_value::<MomentMediaQuery>(json!({"variant":"preview"})).is_err());
        let thumb: MomentMediaQuery = serde_json::from_value(json!({"variant":"thumb"})).unwrap();
        assert_eq!(thumb.variant, MomentMediaVariant::Thumb);
    }

    async fn call(app: &Router, token: Option<&str>, uri: &str) -> (u16, Vec<u8>) {
        let mut request = Request::builder().uri(uri);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), 65_536).await.unwrap();
        (status, body.to_vec())
    }

    #[tokio::test]
    async fn moments_routes_enforce_scopes_and_validate_queries() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&temp.path().join("data")).unwrap());
        store.create_account("one").unwrap();
        store.create_account("two").unwrap();
        let owner = "owner-token-for-moments-api-tests";
        let read = "r".repeat(40);
        store
            .issue_token(
                "moments-reader",
                &format!("{:x}", Sha256::digest(read.as_bytes())),
                &["one".into()],
                &["read".into()],
                None,
            )
            .unwrap();
        let media = "m".repeat(40);
        store
            .issue_token(
                "moments-media",
                &format!("{:x}", Sha256::digest(media.as_bytes())),
                &["one".into()],
                &["media".into()],
                None,
            )
            .unwrap();
        let app = crate::router(Core::new(store, None).unwrap(), owner);

        let cases = [
            (None, "/v1/accounts/one/moments", 401, None),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments",
                409,
                Some("profile_keys_missing"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/two/moments",
                403,
                Some("forbidden"),
            ),
            (
                Some(media.as_str()),
                "/v1/accounts/one/moments",
                403,
                Some("forbidden"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments?before=not-a-number",
                400,
                Some("invalid_request"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments?limit=101",
                400,
                Some("invalid_request"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments?author=has%20space",
                400,
                Some("invalid_request"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments/1",
                409,
                Some("profile_keys_missing"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments/0",
                400,
                Some("invalid_request"),
            ),
            (
                Some(media.as_str()),
                "/v1/accounts/one/moments/1",
                403,
                Some("forbidden"),
            ),
            (
                Some(read.as_str()),
                "/v1/accounts/one/moments/1/media/0/content",
                403,
                Some("forbidden"),
            ),
            (
                Some(media.as_str()),
                "/v1/accounts/one/moments/1/media/0/content?variant=thumb",
                409,
                Some("profile_keys_missing"),
            ),
            (
                Some(media.as_str()),
                "/v1/accounts/one/moments/1/media/64/content",
                400,
                Some("invalid_request"),
            ),
            (
                Some(media.as_str()),
                "/v1/accounts/one/moments/not-an-id/media/0/content",
                400,
                Some("invalid_request"),
            ),
        ];
        for (token, uri, status, code) in cases {
            let (got, body) = call(&app, token, uri).await;
            assert_eq!(got, status, "{uri}");
            if let Some(code) = code {
                let body: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body["error"]["code"], code, "{uri}");
            }
        }
        for uri in [
            "/v1/accounts/one/moments/1/media/0/content?variant=preview",
            "/v1/accounts/one/moments/1/media/not-a-number/content",
        ] {
            let (status, _) = call(&app, Some(media.as_str()), uri).await;
            assert_eq!(status, 400, "{uri}");
        }
    }
}
