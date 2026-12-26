//! Privacy-safe wording for errors shown in desktop UI surfaces.
//!
//! Hub client errors carry transport details such as endpoint URLs, ports,
//! account IDs and response bodies. Those stay in local diagnostics; on-screen
//! copy uses a mapped sentence for a known failure code or status, and
//! otherwise a generic sentence that never includes raw error text.

use anyhow::Error;
use wechat_hub_client::client::{HubApiError, is_transport_error, transport_error_status};

use crate::i18n;

fn hub_api_error(error: &Error) -> Option<&HubApiError> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<HubApiError>())
}

fn status_message(status: u16) -> &'static str {
    match status {
        401 => "Sign in to this account first",
        403 => "This action is not allowed for this account.",
        404 => "The requested item is no longer available.",
        408 | 504 => "The service took too long to respond. Try again.",
        409 => "This account is busy. Try again when it is idle.",
        429 => "Too many requests. Wait a moment and try again.",
        500..=599 => "The service is temporarily unavailable. Try again shortly.",
        _ => "The operation did not complete. Try again later.",
    }
}

/// Returns a short, user-facing sentence describing `error` without raw
/// endpoints, account IDs or server responses.
pub(crate) fn user_error_detail(error: &Error) -> String {
    if let Some(api) = hub_api_error(error) {
        let message = match api.code.as_deref().unwrap_or_default() {
            "operation_in_progress" => "This account is busy. Try again when it is idle.",
            "auth_required" | "profile_keys_missing" | "profile_keys_unavailable" => {
                "Sign in to this account first"
            }
            "account_sign_out_required" => "Log out of this account before removing it.",
            "forbidden" | "mention_all_forbidden" | "owner_token_required" => {
                "This action is not allowed for this account."
            }
            "not_found" | "account_not_found" | "message_not_found" | "moment_not_found" => {
                "The requested item is no longer available."
            }
            "invalid_request" => "The request was not valid. Check the input and try again.",
            "too_many_pending_logins" => "Too many requests. Wait a moment and try again.",
            "event_cursor_expired" => "The connection changed. Try again",
            _ => status_message(api.status),
        };
        return i18n::t(message);
    }
    if let Some(status) = transport_error_status(error) {
        return i18n::t(status_message(status));
    }
    if is_transport_error(error) {
        return i18n::t("Check the connection and try again.");
    }
    i18n::t("The operation did not complete. Try again later.")
}

#[cfg(test)]
mod tests {
    use super::{status_message, user_error_detail};
    use wechat_hub_client::client::HubApiError;

    const ENDPOINT: &str =
        "http://127.0.0.1:6174/v1/accounts/account-13558291700070625418/login-attempts";

    fn hub_error(status: u16, code: Option<&str>) -> anyhow::Error {
        let detail = format!(
            "start login: HTTP {status}: {{\"error\":{{\"code\":\"{}\"}}}} {ENDPOINT}",
            code.unwrap_or("unknown")
        );
        anyhow::Error::new(HubApiError {
            status,
            code: code.map(str::to_owned),
            detail,
        })
        .context("start login")
    }

    #[test]
    fn hub_errors_never_expose_endpoints_ids_or_response_bodies() {
        for (status, code) in [
            (409, Some("operation_in_progress")),
            (401, None),
            (404, Some("not_found")),
            (503, None),
        ] {
            let text = user_error_detail(&hub_error(status, code));
            assert!(!text.is_empty());
            for leaked in [
                "http",
                "127.0.0.1",
                "6174",
                "account-",
                "start login",
                "operation_in_progress",
                "{",
            ] {
                assert!(!text.contains(leaked), "leaked {leaked:?} in {text:?}");
            }
        }
    }

    #[test]
    fn unknown_errors_use_generic_copy_without_raw_transport_text() {
        let error = anyhow::anyhow!("HTTP status client error (409 Conflict) for url ({ENDPOINT})");
        let text = user_error_detail(&error);
        assert!(!text.is_empty());
        assert!(!text.contains("http"));
        assert!(!text.contains("127.0.0.1"));
        assert!(!text.contains("6174"));
        assert!(!text.contains("account-"));
    }

    #[test]
    fn http_statuses_map_to_plain_language() {
        assert_eq!(
            status_message(409),
            "This account is busy. Try again when it is idle."
        );
        assert_eq!(
            status_message(404),
            "The requested item is no longer available."
        );
        assert_eq!(
            status_message(503),
            "The service is temporarily unavailable. Try again shortly."
        );
        assert_eq!(
            status_message(418),
            "The operation did not complete. Try again later."
        );
        for status in [400, 401, 403, 404, 408, 409, 429, 500, 503, 504] {
            let text = status_message(status);
            for leaked in ["http", "127.0.0.1", "6174", "account-", "{"] {
                assert!(!text.contains(leaked), "leaked {leaked:?} in {text:?}");
            }
        }
    }
}
