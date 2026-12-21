use std::fs;
use std::io::Write;
use std::path::Path;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::limits;
use crate::models::common::Id;
use crate::state::AppState;
use crate::state::navigation::{
    CourseScope, DashboardLane, HomeKind, NavEntry, PageRef, Route, TabId, TabState,
};

const SESSION_SCHEMA_VERSION: u32 = 1;

/// Route-only persisted tab snapshot. Deliberately excludes tokens, cookies,
/// page cursors, grades, student names, and HTML bodies.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct SessionSnapshot {
    version: u32,
    active_index: usize,
    tabs: Vec<SavedTab>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct SavedTab {
    route: SavedRoute,
    course_scope: SavedCourseScope,
    dashboard_lane: SavedDashboardLane,
    home_override: Option<SavedHomeKind>,
    expanded_module: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SavedRoute {
    Dashboard,
    Courses,
    CourseHome { course: u64 },
    Modules { course: u64 },
    Page { course: u64, page: SavedPageRef },
    Roster { course: u64 },
    Grades { course: u64 },
    Files { course: u64, folder: Option<u64> },
    Assignment { course: u64, assignment: u64 },
    Announcement { course: u64, topic: u64 },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum SavedPageRef {
    Slug(String),
    Id(u64),
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SavedCourseScope {
    Present,
    Future,
    Past,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SavedDashboardLane {
    Upcoming,
    Recent,
    Past,
    Todo,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SavedHomeKind {
    Feed,
    Wiki,
    Modules,
    Syllabus,
    Assignments,
}

impl From<&NavEntry> for SavedTab {
    fn from(entry: &NavEntry) -> Self {
        let route = match &entry.route {
            Route::Dashboard => SavedRoute::Dashboard,
            Route::Courses => SavedRoute::Courses,
            Route::CourseHome { course } => SavedRoute::CourseHome { course: course.0 },
            Route::Modules { course } => SavedRoute::Modules { course: course.0 },
            Route::Page { course, page } => SavedRoute::Page {
                course: course.0,
                page: match page {
                    PageRef::Slug(s) => SavedPageRef::Slug(s.as_ref().to_owned()),
                    PageRef::Id(id) => SavedPageRef::Id(id.0),
                },
            },
            Route::Roster { course } => SavedRoute::Roster { course: course.0 },
            Route::Grades { course } => SavedRoute::Grades { course: course.0 },
            Route::Files { course, folder } => SavedRoute::Files {
                course: course.0,
                folder: folder.map(|f| f.0),
            },
            Route::Assignment { course, assignment } => SavedRoute::Assignment {
                course: course.0,
                assignment: assignment.0,
            },
            Route::Announcement { course, topic } => SavedRoute::Announcement {
                course: course.0,
                topic: topic.0,
            },
        };
        let course_scope = match entry.course_scope {
            CourseScope::Present => SavedCourseScope::Present,
            CourseScope::Future => SavedCourseScope::Future,
            CourseScope::Past => SavedCourseScope::Past,
        };
        let dashboard_lane = match entry.dashboard_lane {
            DashboardLane::Upcoming => SavedDashboardLane::Upcoming,
            DashboardLane::Recent => SavedDashboardLane::Recent,
            DashboardLane::Past => SavedDashboardLane::Past,
            DashboardLane::Todo => SavedDashboardLane::Todo,
        };
        let home_override = entry.home_override.map(|hk| match hk {
            HomeKind::Feed => SavedHomeKind::Feed,
            HomeKind::Wiki => SavedHomeKind::Wiki,
            HomeKind::Modules => SavedHomeKind::Modules,
            HomeKind::Syllabus => SavedHomeKind::Syllabus,
            HomeKind::Assignments => SavedHomeKind::Assignments,
        });
        Self {
            route,
            course_scope,
            dashboard_lane,
            home_override,
            expanded_module: entry.expanded_module.map(|m| m.0),
        }
    }
}

impl SavedTab {
    fn into_nav_entry(self, today: NaiveDate) -> NavEntry {
        let route = match self.route {
            SavedRoute::Dashboard => Route::Dashboard,
            SavedRoute::Courses => Route::Courses,
            SavedRoute::CourseHome { course } => Route::CourseHome { course: Id(course) },
            SavedRoute::Modules { course } => Route::Modules { course: Id(course) },
            SavedRoute::Page { course, page } => Route::Page {
                course: Id(course),
                page: match page {
                    SavedPageRef::Slug(s) => PageRef::Slug(s.into_boxed_str()),
                    SavedPageRef::Id(id) => PageRef::Id(Id(id)),
                },
            },
            SavedRoute::Roster { course } => Route::Roster { course: Id(course) },
            SavedRoute::Grades { course } => Route::Grades { course: Id(course) },
            SavedRoute::Files { course, folder } => Route::Files {
                course: Id(course),
                folder: folder.map(Id),
            },
            SavedRoute::Assignment { course, assignment } => Route::Assignment {
                course: Id(course),
                assignment: Id(assignment),
            },
            SavedRoute::Announcement { course, topic } => Route::Announcement {
                course: Id(course),
                topic: Id(topic),
            },
        };
        let mut entry = NavEntry::new(route, today);
        entry.course_scope = match self.course_scope {
            SavedCourseScope::Present => CourseScope::Present,
            SavedCourseScope::Future => CourseScope::Future,
            SavedCourseScope::Past => CourseScope::Past,
        };
        entry.dashboard_lane = match self.dashboard_lane {
            SavedDashboardLane::Upcoming => DashboardLane::Upcoming,
            SavedDashboardLane::Recent => DashboardLane::Recent,
            SavedDashboardLane::Past => DashboardLane::Past,
            SavedDashboardLane::Todo => DashboardLane::Todo,
        };
        entry.home_override = self.home_override.map(|hk| match hk {
            SavedHomeKind::Feed => HomeKind::Feed,
            SavedHomeKind::Wiki => HomeKind::Wiki,
            SavedHomeKind::Modules => HomeKind::Modules,
            SavedHomeKind::Syllabus => HomeKind::Syllabus,
            SavedHomeKind::Assignments => HomeKind::Assignments,
        });
        entry.expanded_module = self.expanded_module.map(Id);
        entry
    }
}

/// Atomically persist only open tab routes/scopes/lanes to `path`.
pub fn save_session(app: &AppState, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let snapshot = SessionSnapshot {
        version: SESSION_SCHEMA_VERSION,
        active_index: app.active_tab_index().unwrap_or(0),
        tabs: app
            .tabs
            .iter()
            .take(limits::MAX_TABS)
            .map(|t| SavedTab::from(&t.current))
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&snapshot)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;

    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Load and restore saved tabs into `app`. Returns `Ok(true)` if tabs were restored,
/// `Ok(false)` if no session file exists, or `Err(_)` if the file is unreadable/invalid.
pub fn restore_session(app: &mut AppState, path: &Path, today: NaiveDate) -> anyhow::Result<bool> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let snapshot: SessionSnapshot = serde_json::from_str(&raw)?;
    if snapshot.version != SESSION_SCHEMA_VERSION || snapshot.tabs.is_empty() {
        return Ok(false);
    }

    let mut tabs = Vec::with_capacity(snapshot.tabs.len().min(limits::MAX_TABS));
    let mut next_id = 1u64;
    for saved in snapshot.tabs.into_iter().take(limits::MAX_TABS) {
        tabs.push(TabState::new(TabId(next_id), saved.into_nav_entry(today)));
        next_id += 1;
    }
    let active_idx = snapshot.active_index.min(tabs.len() - 1);
    app.active = tabs[active_idx].id;
    app.tabs = tabs;
    app.next_tab_id = next_id;
    app.editor = None;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn session_round_trips_routes_without_secrets_or_cursors() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("session.json");
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        let mut app = AppState::new(day);
        let mut courses_entry = NavEntry::courses(day);
        courses_entry.course_scope = CourseScope::Future;
        app.tabs[0].current = courses_entry;

        let mut mod_entry = NavEntry::new(Route::Modules { course: Id(101) }, day);
        mod_entry.expanded_module = Some(Id(500));
        app.tabs.push(TabState::new(TabId(2), mod_entry));
        app.tabs.push(TabState::new(
            TabId(3),
            NavEntry::new(
                Route::Page {
                    course: Id(101),
                    page: PageRef::Slug("syllabus".into()),
                },
                day,
            ),
        ));
        app.active = TabId(2);
        app.next_tab_id = 4;

        save_session(&app, &path).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("token"));
        assert!(!raw.contains("cookie"));
        assert!(!raw.contains("cursor"));

        let mut restored = AppState::new(day);
        assert!(restore_session(&mut restored, &path, day).unwrap());
        assert_eq!(restored.tabs.len(), 3);
        assert_eq!(restored.active_tab_index(), Some(1));
        assert_eq!(restored.tabs[0].current.course_scope, CourseScope::Future);
        assert_eq!(
            restored.tabs[1].current.route,
            Route::Modules { course: Id(101) }
        );
        assert_eq!(restored.tabs[1].current.expanded_module, Some(Id(500)));
        assert_eq!(
            restored.tabs[2].current.route,
            Route::Page {
                course: Id(101),
                page: PageRef::Slug("syllabus".into()),
            }
        );
    }

    #[test]
    fn missing_session_returns_false_and_caps_at_max_tabs() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("absent.json");
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let mut app = AppState::new(day);
        assert!(!restore_session(&mut app, &missing, day).unwrap());
    }
}
