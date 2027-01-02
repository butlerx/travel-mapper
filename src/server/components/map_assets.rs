use crate::server::routes::static_assets::asset_url;
use leptos::prelude::*;

/// Styles and the page script for a map. `script` is its path under `static/`.
#[component]
pub fn MapAssets(script: &'static str) -> impl IntoView {
    view! {
        <link rel="stylesheet" href=asset_url("js/maplibre.css") />
        <script type="module" src=asset_url(script)></script>
    }
}
