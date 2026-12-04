use pear_core::{AlbumId, ArtistId, PlaylistId};

/// Маршрут поточного екрана застосунку.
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
    /// Заголовок сторінки для titlebar / хлібних крихт.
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

/// Браузерна історія навігації зі стеком Back / Forward.
#[derive(Debug, Clone)]
pub struct NavigationHistory {
    entries: Vec<Route>,
    cursor: usize,
    max_entries: usize,
}

impl NavigationHistory {
    /// Створює історію навігації з початковим маршрутом.
    #[must_use]
    pub fn new(initial: Route) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
            max_entries: 64,
        }
    }

    /// Поточний активний маршрут.
    #[must_use]
    pub fn current(&self) -> &Route {
        self.entries.get(self.cursor).unwrap_or(&Route::Home)
    }

    /// Чи можливий перехід назад (Back).
    #[must_use]
    pub const fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    /// Чи можливий перехід уперед (Forward).
    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// Переходить на новий маршрут, відкидаючи forward-гілку.
    /// Повертає `true`, якщо маршрут реально змінився.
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

    /// Крок назад в історії навігації.
    pub fn go_back(&mut self) -> bool {
        if !self.can_go_back() {
            return false;
        }
        self.cursor -= 1;
        true
    }

    /// Крок уперед в історії навігації.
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

        // Повторний перехід на той самий маршрут ігнорується.
        assert!(!history.navigate(Route::Home));

        assert!(history.navigate(Route::Explore));
        assert!(history.navigate(Route::Library));
        assert!(history.can_go_back());
        assert!(!history.can_go_forward());

        assert!(history.go_back());
        assert_eq!(history.current(), &Route::Explore);
        assert!(history.can_go_forward());

        // Перехід на нову гілку очищує forward-історію.
        assert!(history.navigate(Route::Plugins));
        assert_eq!(history.current(), &Route::Plugins);
        assert!(!history.can_go_forward());
        assert!(history.go_back());
        assert_eq!(history.current(), &Route::Explore);
    }
}
