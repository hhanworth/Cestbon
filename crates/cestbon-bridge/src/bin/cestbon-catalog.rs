//! Catalog metadata CLI using the shared web-player credential source.
use cestbon_bridge::{Availability, CatalogPage, CatalogQuery, NativeBridge};
use cestbon_domain::{BrowseTarget, CatalogProvider, Track};
use serde_json::{Value, json};
use std::{error::Error, process::ExitCode};
const USAGE: &str = "用法：cestbon-catalog capabilities | <storefront> album <id> | <storefront> artist <id> | <storefront> charts | <storefront> search <term> | <storefront> {playlist|album-tracks|artist-albums|stations} <id-or-term> [offset]\n目录查询自动发现 Apple Music 网页凭据。";
fn tracks(rows: &[Track]) -> Value {
    Value::Array(rows.iter().map(|t| json!({"id":t.id().as_str(),"title":t.title(),"artist":t.artist(),"album":t.album()})).collect())
}
async fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if matches!(args.as_slice(),[s] if s=="--help" || s=="-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if matches!(args.as_slice(),[s] if s=="capabilities") {
        let mut states = serde_json::Map::new();
        for c in NativeBridge::capabilities() {
            states.insert(
                c.name.into(),
                Value::from(match c.state {
                    Availability::NativeAccountRequired => "native_account_required",
                    Availability::NativeSubscriptionRequired => "native_subscription_required",
                    Availability::WebPlayerCredential => "web_player_credential",
                    Availability::OptionalNativeRuntime => "optional_native_runtime",
                }),
            );
        }
        println!("{}", Value::Object(states));
        return Ok(());
    }
    if let [region, kind, term, offset @ ..] = args.as_slice()
        && matches!(
            kind.as_str(),
            "playlist" | "album-tracks" | "artist-albums" | "stations"
        )
    {
        let offset = match offset {
            [] => 0,
            [n] => n.parse()?,
            _ => return Err(USAGE.into()),
        };
        let target = match kind.as_str() {
            "playlist" => BrowseTarget::Playlist(term.clone()),
            "album-tracks" => BrowseTarget::Album(term.clone()),
            "artist-albums" => BrowseTarget::Artist(term.clone()),
            _ => BrowseTarget::Stations(term.clone()),
        };
        let page = NativeBridge::new(region)?.browse(target, offset).await?;
        println!(
            "{}",
            json!({"next_offset":page.next_offset,"items":page.items.iter().map(|h|json!({"id":h.external_id,"title":h.title,"detail":h.subtitle,"share_url":h.share_url})).collect::<Vec<_>>() })
        );
        return Ok(());
    }
    let (region, query) = match args.as_slice() {
        [region, kind, id] if kind == "album" => (region, CatalogQuery::Album(id)),
        [region, kind, id] if kind == "artist" => (region, CatalogQuery::Artist(id)),
        [region, kind, term] if kind == "search" => (region, CatalogQuery::Search(term, 25)),
        [region, kind] if kind == "charts" => (region, CatalogQuery::TopSongs(25)),
        _ => return Err(USAGE.into()),
    };
    let bridge = NativeBridge::new(region)?;
    let page = bridge.query(query).await?;
    let json = match page {
        CatalogPage::Songs(s) => tracks(&s),
        CatalogPage::Album(p) => {
            json!({"id":p.album.id().as_str(),"title":p.album.title(),"tracks":tracks(&p.tracks),"has_more_tracks":p.has_more_tracks})
        }
        CatalogPage::Artist(p) => {
            json!({"id":p.artist.id().as_str(),"name":p.artist.name(),"albums":p.albums.iter().map(|a|json!({"id":a.id().as_str(),"title":a.title()})).collect::<Vec<_>>(),"has_more_albums":p.has_more_albums})
        }
    };
    println!("{json}");
    Ok(())
}
#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
