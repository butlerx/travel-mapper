//! `TripIt` API integration: OAuth signing and API client.

mod auth;
mod fetch;

pub use auth::{AuthError, OAuthTokenPair, TripItAuth, TripItConsumer};
#[cfg(test)]
pub use fetch::Trip;
pub use fetch::{FetchError, FetchedTrips, TripItApi, TripItClient, fetch_trips};
