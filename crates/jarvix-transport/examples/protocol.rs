fn main() -> std::io::Result<()> {
    serde_json::to_writer(std::io::stdout().lock(), &jarvix_transport::protocol())
        .map_err(std::io::Error::other)
}
