//! Turns engine errors into miette reports that print their message with
//! terminal styling.
//!
//! # Responsibilities
//!
//! - Wrap one engine error so a miette report prints its message with terminal
//!   styling but still carries the error's codes, labels and sources.
//! - Install the engine's report handler as miette's process-wide hook.
//!
//! # Design
//!
//! An error's own `Display` stays plain text. [`engine_report`] adds the
//! styling through [`StyledDiagnosticProxy`], so an error type never needs to
//! know how it is printed.

// Current crate
use super::*;

// =============================================================================
// Miette Presentation
// =============================================================================

/// Prints an engine error's message with terminal styling for a report.
///
/// Only the message is styled. The error's code, help, labels, severity and
/// source pass through unchanged. This adapter is allowed to add style because
/// it is the reporting boundary, not the error type itself.
pub struct StyledDiagnosticProxy<E> {
    wrapped_error: E,
}

impl<E> StyledDiagnosticProxy<E> {
    /// Wraps an engine error so a report prints its message with terminal
    /// styling.
    ///
    /// # Examples
    ///
    /// ```
    /// use pill_core::error::{BuildError, StyledDiagnosticProxy};
    ///
    /// let proxy = StyledDiagnosticProxy::new(BuildError::Cancelled);
    /// assert!(matches!(proxy.into_inner(), BuildError::Cancelled));
    /// ```
    pub fn new(wrapped_error: E) -> Self {
        Self { wrapped_error }
    }

    /// Returns the engine error this proxy wraps.
    pub fn into_inner(self) -> E {
        self.wrapped_error
    }
}

impl<E> fmt::Display for StyledDiagnosticProxy<E>
where
    E: EngineMessage,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Step 1: Render the styled message into a local string. The block ends
        // the mutable borrow of that string before the next step writes it.
        let mut styled_message = String::new();
        {
            let mut renderer = TerminalMessageRenderer::new(&mut styled_message);
            self.wrapped_error.render_message(&mut renderer)?;
        }
        // Step 2: Write the finished message to the caller's formatter.
        formatter.write_str(&styled_message)
    }
}

impl<E: fmt::Debug> fmt::Debug for StyledDiagnosticProxy<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.wrapped_error, formatter)
    }
}

impl<E> std::error::Error for StyledDiagnosticProxy<E>
where
    E: EngineMessage + miette::Diagnostic,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.wrapped_error.source()
    }
}

impl<E> miette::Diagnostic for StyledDiagnosticProxy<E>
where
    E: EngineMessage + miette::Diagnostic,
{
    fn code<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.wrapped_error.code()
    }

    fn severity(&self) -> Option<miette::Severity> {
        self.wrapped_error.severity()
    }

    fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.wrapped_error.help()
    }

    fn url<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.wrapped_error.url()
    }

    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        self.wrapped_error.source_code()
    }

    fn labels(&self) -> Option<Box<dyn Iterator<Item = miette::LabeledSpan> + '_>> {
        self.wrapped_error.labels()
    }

    fn related<'a>(&'a self) -> Option<Box<dyn Iterator<Item = &'a dyn miette::Diagnostic> + 'a>> {
        self.wrapped_error.related()
    }

    fn diagnostic_source(&self) -> Option<&dyn miette::Diagnostic> {
        self.wrapped_error.diagnostic_source()
    }
}

/// Prints a report without miette's graphical layout: the code, the severity
/// label, the message, the help line and the cause chain.
///
/// The styled message is set up by [`engine_report`], which wraps the error in
/// [`StyledDiagnosticProxy`] before miette turns it into a report.
///
/// # Design
///
/// No engine error carries a source location or a label, so the graphical layout,
/// which exists to draw those, is not needed. What a reader does need is kept:
/// the stable code, the message, the help line an error may define, and every
/// cause down the chain.
#[derive(Debug, Default)]
pub struct EngineReportHandler {}

impl miette::ReportHandler for EngineReportHandler {
    fn debug(
        &self,
        error: &dyn miette::Diagnostic,
        formatter: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        // Step 1: The code heads the report on a line of its own. Rust prints
        // its `Error: ` prefix before it, so the terminal shows the code first
        // and the message under it.
        if let Some(code) = error.code() {
            writeln!(formatter, "{code}")?;
            writeln!(formatter)?;
        }
        // Step 2: The message, under its severity.
        let severity = error.severity().unwrap_or(miette::Severity::Error);
        let severity_label = match severity {
            miette::Severity::Advice => "advice",
            miette::Severity::Warning => "warning",
            miette::Severity::Error => "error",
        };
        write!(formatter, "  {severity_label}: {error}")?;
        // Step 3: The help line an error defines, when it has one.
        if let Some(help) = error.help() {
            write!(formatter, "\n  help: {help}")?;
        }
        // Step 4: Every cause in turn, each one the source of the one before,
        // so the reader can follow an I/O or build failure down to its origin.
        let mut cause = std::error::Error::source(error);
        while let Some(current_cause) = cause {
            write!(formatter, "\n  caused by: {current_cause}")?;
            cause = current_cause.source();
        }
        Ok(())
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Installs the engine report handler as miette's process-wide hook.
///
/// Call it once at the top-level reporting boundary, before anything prints a
/// report.
pub fn install_engine_report_handler() {
    // miette keeps one hook per process, so a second call changes nothing and
    // the first hook keeps formatting every report.
    let _ = miette::set_hook(Box::new(
        |_error: &(dyn miette::Diagnostic + 'static)| -> Box<dyn miette::ReportHandler> {
            Box::new(EngineReportHandler::default())
        },
    ));
}

/// Turns one engine error into a miette report whose message is printed with
/// terminal styling.
///
/// The message is the one the error defines, rendered for a terminal. miette
/// still carries the error's code, help, labels and source.
pub fn engine_report<E>(error: E) -> miette::Report
where
    E: EngineMessage + miette::Diagnostic + Send + Sync + 'static,
{
    miette::Report::new(StyledDiagnosticProxy::new(error))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use miette::ReportHandler;

    /// Formats one diagnostic through the engine handler, the way `main`
    /// returning an `Err` does.
    fn render_report(diagnostic: &dyn miette::Diagnostic) -> String {
        struct HandlerOutput<'diagnostic>(&'diagnostic dyn miette::Diagnostic);

        impl fmt::Debug for HandlerOutput<'_> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                EngineReportHandler::default().debug(self.0, formatter)
            }
        }

        format!("{:?}", HandlerOutput(diagnostic))
    }

    /// The report keeps the stable code, the message and the help line an
    /// error defines.
    #[test]
    fn report_keeps_code_message_and_help() {
        let error = ModuleError::AbiVersionMismatch {
            module: "pill_spline".to_string(),
            module_version: 3,
            host_version: 4,
        };
        let report = render_report(&error);
        assert!(report.contains("host::module"), "{report}");
        assert!(report.contains("pill_spline"), "{report}");
        assert!(
            report.contains("help: rebuild the module against the current engine sources"),
            "{report}"
        );
    }

    /// The report prints the cause chain, so an I/O failure names its origin.
    #[test]
    fn report_keeps_the_cause_chain() {
        let error = ConfigError::ProjectManifestReadFailed {
            path: "Cargo.toml".to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "the file is missing"),
        };
        let report = render_report(&error);
        assert!(
            report.contains("failed to read project manifest"),
            "{report}"
        );
        assert!(
            report.contains("caused by: the file is missing"),
            "{report}"
        );
    }
}
