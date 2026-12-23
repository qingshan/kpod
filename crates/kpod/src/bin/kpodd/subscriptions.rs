//! Podcast directory search and new subscriptions (`library_query` and
//! `feed_add`). The WAF has no controls for these; they are sent over LIPC.

use std::path::Path;

use kpodd::opml::{self, SubscribeResult};
use kpodd::status::{FeedSummary, LibraryShow, LibraryView};
use kpodd::{http, library, sync, SUBSCRIPTIONS_OPML};

use super::{current_config, log, queue, set_error, set_status};

fn show_error(view: &mut LibraryView, error: &str) {
    view.state = "error".into();
    view.error = error.into();
    view.items.clear();
}

/// Look a show up in the podcast directory, or turn a feed URL into one row.
pub(super) fn search(query: String) {
    let query = query.trim().to_string();
    if query.is_empty() {
        set_status(|s| {
            s.library.query.clear();
            show_error(&mut s.library, "Enter a show name or a feed URL.");
        });
        return;
    }
    if query.chars().count() > 200 {
        set_status(|s| show_error(&mut s.library, "Search is too long."));
        return;
    }
    if library::is_feed_url(&query) {
        set_status(|s| {
            let subscribed = s.feeds.iter().any(|f| f.url == query)
                || s.queue_shows.iter().any(|f| f.url == query);
            s.library.query = query.clone();
            s.library.state = "ready".into();
            s.library.error.clear();
            s.library.items = vec![LibraryShow {
                title: library::title_from_url(&query),
                author: String::new(),
                url: query.clone(),
                subscribed,
            }];
        });
        return;
    }
    set_status(|s| {
        s.library.query = query.clone();
        s.library.state = "loading".into();
        s.library.error.clear();
        s.library.items.clear();
    });
    std::thread::spawn(move || {
        let result =
            http::fetch(&library::search_url(&query), Some("application/json")).and_then(|body| {
                let text = String::from_utf8(body)
                    .map_err(|_| "podcast library response was not text".to_string())?;
                library::parse_search(&text)
            });
        set_status(|s| {
            if s.library.query != query {
                return;
            }
            match result {
                Ok(hits) => {
                    let mut urls: Vec<String> =
                        s.feeds.iter().map(|feed| feed.url.clone()).collect();
                    urls.extend(s.queue_shows.iter().map(|show| show.url.clone()));
                    s.library.state = "ready".into();
                    s.library.error.clear();
                    s.library.items = hits
                        .into_iter()
                        .map(|hit| LibraryShow {
                            subscribed: urls.iter().any(|url| url == &hit.url),
                            title: hit.title,
                            author: hit.author,
                            url: hit.url,
                        })
                        .collect();
                }
                Err(error) => show_error(&mut s.library, &error),
            }
        });
    });
}

/// Subscribe to a feed: on the server in queue mode, else in the OPML file.
pub(super) fn add(url: &str, title: &str) {
    if current_config().queue_mode() {
        queue::subscribe(url);
        return;
    }
    let result = match opml::add_subscription(Path::new(SUBSCRIPTIONS_OPML), title, url) {
        Ok(result) => result,
        Err(error) => {
            set_error(error);
            return;
        }
    };
    let feeds = sync::opml_feeds();
    set_status(|s| {
        // Keep counts and sync times until the next sync recomputes them.
        s.feeds = feeds
            .into_iter()
            .map(
                |feed| match s.feeds.iter().find(|old| old.url == feed.url) {
                    Some(old) => FeedSummary {
                        id: feed.id,
                        title: feed.title,
                        ..old.clone()
                    },
                    None => feed,
                },
            )
            .collect();
        for item in &mut s.library.items {
            item.subscribed = s.feeds.iter().any(|feed| feed.url == item.url);
        }
        if s.last_error
            .as_deref()
            .is_some_and(|err| err.contains("no subscriptions"))
        {
            s.last_error = None;
        }
    });
    log(match result {
        SubscribeResult::Added => "feed added",
        SubscribeResult::AlreadySubscribed => "feed already subscribed",
    });
}
