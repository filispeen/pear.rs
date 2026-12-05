use pear_core::{AlbumId, ArtistId, PlaylistId};

/// Route of the active application screen.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Home,
    Explore,
    Library,
    Search,
    Album(AlbumId),
    Playlist(PlaylistId),
    Artist(ArtistId),
    Settings,
    Plugins,
}

impl Route {
    /// Page title for the titlebar and breadcrumbs.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Explore => "Explore",
            Self::Library => "Library",
            Self::Search => "Search",
            Self::Album(_) => "Album",
            Self::Playlist(_) => "Playlist",
            Self::Artist(_) => "Artist",
            Self::Settings => "Settings",
            Self::Plugins => "Plugins",
        }
    }
}

/// Browser-style navigation history with Back and Forward stacks.
#[derive(Debug, Clone)]
pub struct NavigationHistory {
    entries: Vec<Route>,
    cursor: usize,
    max_entries: usize,
}

impl NavigationHistory {
    /// Creates a navigation history with an initial route.
    #[must_use]
    pub fn new(initial: Route) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
            max_entries: 64,
        }
    }

    /// Currently active route.
    #[must_use]
    pub fn current(&self) -> &Route {
        self.entries.get(self.cursor).unwrap_or(&Route::Home)
    }

    /// Whether navigating back is possible.
    #[must_use]
    pub const fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    /// Whether navigating forward is possible.
    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// Navigates to a new route, discarding the forward branch.
    /// Returns `true` if the route actually changed.
    pub fn navigate(&mut self, route: Route) -> bool {
        if self.current() == &route {
            return false;
        }

        self.entries.truncate(self.cursor + 1);
        self.entries.push(route);
        self.cursor = self.entries.len() - 1;

        if self.entries.len() > self.max_entries {
            let overflow = self.entries.len() - self.max_entries;
            self.entries.drain(0..overflow);
            self.cursor = self.cursor.saturating_sub(overflow);
        }

        true
    }

    /// Steps back in navigation history.
    pub fn go_back(&mut self) -> bool {
        if !self.can_go_back() {
            return false;
        }
        self.cursor -= 1;
        true
    }

    /// Steps forward in navigation history.
    pub fn go_forward(&mut self) -> bool {
        if !self.can_go_forward() {
            return false;
        }
        self.cursor += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_back_forward_and_branch_truncation() {
        let mut history = NavigationHistory::new(Route::Home);
        assert_eq!(history.current(), &Route::Home);
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());

        // Navigating to the same route again is ignored.
        assert!(!history.navigate(Route::Home));

        assert!(history.navigate(Route::Explore));
        assert!(history.navigate(Route::Library));
        assert!(history.can_go_back());
        assert!(!history.can_go_forward());

        assert!(history.go_back());
        assert_eq!(history.current(), &Route::Explore);
        assert!(history.can_go_forward());

        // Navigating to a new branch clears forward history.
        assert!(history.navigate(Route::Plugins));
        assert_eq!(history.current(), &Route::Plugins);
        assert!(!history.can_go_forward());
        assert!(history.go_back());
        assert_eq!(history.current(), &Route::Explore);
    }
}
