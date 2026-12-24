use super::RpcError;

#[test]
fn model_operation_failures_preserve_actionable_categories_and_redact_details() {
    for (detail, message) in [
        (
            "secret returned HTTP 403 Forbidden",
            "Sync failed (HTTP 403)",
        ),
        (
            "Provider configuration changed during sync",
            "Provider configuration changed during sync",
        ),
        (
            "provider secret has no base_url configured",
            "Provider base URL is required",
        ),
        (
            "provider base_url is required for secret",
            "Provider base URL is required",
        ),
        (
            "invalid TOML in secret",
            "Sync failed (invalid configuration)",
        ),
        (
            "invalid config in secret",
            "Sync failed (invalid configuration)",
        ),
        ("fix invalid secret", "Sync failed (invalid configuration)"),
        (
            "invalid models.dev JSON secret",
            "Sync failed (invalid response)",
        ),
        (
            "invalid OpenAI models JSON secret",
            "Sync failed (invalid response)",
        ),
        (
            "OpenAI models response missing secret",
            "Sync failed (invalid response)",
        ),
        (
            "failed to write secret",
            "Sync failed (read or write error)",
        ),
        ("failed to read secret", "Sync failed (read or write error)"),
        ("fetch failed: secret", "Sync failed (request error)"),
        ("secret", "Sync failed"),
    ] {
        let error = RpcError::model_operation("Sync", detail);
        assert_eq!(error.code, -32000);
        assert_eq!(error.message, message);
    }
}
