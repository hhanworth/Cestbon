//! Ordered online pages without credentials or platform-specific presentation code.
use crate::{CatalogFailure, SearchHit, Thumbnail};
use std::{future::Future, pin::Pin, sync::Arc};

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FeedTarget {
    Search,
    Home {
        personalized: bool,
    },
    Discover,
    Radio,
    /// An Apple Music category or editorial room returned by the provider.
    Page(String),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FeedLayout {
    #[default]
    Shelf,
    Hero,
    SquareHero,
    Portrait,
    Categories,
    Tracks,
    /// A featured artist release, alongside its chart on wide screens.
    Release,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FeedCard {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub heading: String,
    pub description: String,
    /// Present for playable/catalog resources, absent for editorial navigation.
    pub resource: Option<SearchHit>,
    pub page_url: Option<String>,
    /// Official content that opens in the user's external browser.
    pub external_url: Option<String>,
    pub browse: Option<crate::BrowseTarget>,
    pub share_url: Option<String>,
    pub artwork_url: Option<String>,
    #[serde(skip)]
    pub artwork: Option<Arc<Thumbnail>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FeedSection {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub more_url: Option<String>,
    pub layout: FeedLayout,
    pub items: Vec<FeedCard>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FeedPage {
    pub title: String,
    pub sections: Vec<FeedSection>,
    /// Public editorial content can remain usable after personal content fails.
    #[serde(skip)]
    pub personalization_error: Option<CatalogFailure>,
}

pub type FeedFuture<'a> =
    Pin<Box<dyn Future<Output = Result<FeedPage, CatalogFailure>> + Send + 'a>>;
