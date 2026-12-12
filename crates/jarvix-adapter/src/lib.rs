mod genai;
mod routing;

pub use self::{
    genai::GenaiAdapter,
    routing::{ProviderProtocol, ProviderRoute, ProviderRouter},
};
