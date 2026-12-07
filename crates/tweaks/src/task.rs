//! Scheduled-task enabled state, via the Task Scheduler wrappers in the startup crate.
//! The Startup page's read-only rule for built-in tasks does not apply here.

use crate::model::TaskCurrent;

/// `HRESULT_FROM_WIN32` of ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND, as the startup crate prints them.
pub fn is_not_found(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("0x80070002") || e.contains("0x80070003")
}

pub fn read(path: &str) -> Result<TaskCurrent, String> {
    match startup::sources::tasks::task_enabled(path) {
        Ok(enabled) => Ok(TaskCurrent::Enabled(enabled)),
        Err(e) if is_not_found(&e) => Ok(TaskCurrent::NotPresent),
        Err(e) => Err(e),
    }
}

pub fn write(path: &str, enabled: bool) -> Result<(), String> {
    startup::sources::tasks::set_task_enabled(path, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_hresults_are_recognised() {
        assert!(is_not_found("task not found or not accessible: The system cannot find the file specified. (0x80070002)"));
        assert!(is_not_found("task folder not found or not accessible: The system cannot find the path specified. (0x80070003)"));
        assert!(!is_not_found("task not found or not accessible: Access is denied. (0x80070005)"));
    }
}
