use crate::futures;
use crate::graphics;
use crate::shell;

/// An error that occurred while running an application.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The futures executor could not be created.
    #[error("the futures executor could not be created")]
    ExecutorCreationFailed(futures::io::Error),

    /// The application window could not be created.
    #[error("the application window could not be created")]
    WindowCreationFailed(Box<dyn std::error::Error + Send + Sync>),

    /// The application graphics context could not be created.
    #[error("the application graphics context could not be created")]
    GraphicsCreationFailed(graphics::Error),

    /// The event loop ended with an error, such as a lost connection to the
    /// display server.
    #[error("the event loop failed")]
    EventLoopFailed(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<shell::Error> for Error {
    fn from(error: shell::Error) -> Error {
        match error {
            shell::Error::ExecutorCreationFailed(error) => {
                Error::ExecutorCreationFailed(error)
            }
            shell::Error::WindowCreationFailed(error) => {
                Error::WindowCreationFailed(Box::new(error))
            }
            shell::Error::GraphicsCreationFailed(error) => {
                Error::GraphicsCreationFailed(error)
            }
            shell::Error::EventLoopFailed(error) => {
                Error::EventLoopFailed(Box::new(error))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assert_send_sync() {
        fn _assert<T: Send + Sync>() {}
        _assert::<Error>();
    }

    #[test]
    fn a_lost_connection_is_an_error() {
        let lost = shell::winit::error::EventLoopError::ExitFailure(32);
        let error = Error::from(shell::Error::EventLoopFailed(lost));

        assert!(matches!(error, Error::EventLoopFailed(_)));
    }
}
