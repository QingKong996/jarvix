use serde_json::json;

#[test]
fn collaboration_headers_show_targets_without_exposing_message_bodies() {
    let args = json!({"name":"worker","to":"sa-2","id":"sa-1","ids":["sa-3"],"content":"private"});
    for (tool, expected) in [
        ("spawn_subagent", "↳ spawn_subagent (worker)"),
        ("send_message", "✉ send_message → sa-2"),
        ("kill_subagent", "✕ kill_subagent sa-1"),
        ("wait_subagent", "◷ wait_subagent sa-3"),
        ("list_subagents", "≡ list_subagents"),
        ("whiteboard_read", "▦ whiteboard_read"),
        ("whiteboard_append", "▦ whiteboard_append"),
        ("whiteboard_patch", "± whiteboard_patch"),
    ] {
        assert_eq!(crate::format_tool_header(tool, &args), expected);
    }
}

#[test]
fn format_tool_header_formats_view_image_path() {
    assert_eq!(
        crate::format_tool_header(
            jarvix_transport::view_image::VIEW_IMAGE_TOOL,
            &json!({ "path": "screenshots/ui.png" })
        ),
        "▣ view_image screenshots/ui.png"
    );
}
