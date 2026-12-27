//! Signs in to one more account by running the provider's own login command.
//! Ban-Tray never sees a password or token: they stay between the browser and the CLI.
use crate::providers::{self, Provider};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Duration,
};

#[derive(Debug, PartialEq)]
pub enum Step {
    Opening,
    /// The browser reports back to the CLI by itself.
    Browser,
    /// The browser shows a code to paste here.
    Code,
    Checking,
    Failed(String),
}
pub enum Event {
    Page(String),
    Done(Result<(), String>),
}

pub struct SignIn {
    pub provider: Provider,
    pub profile: PathBuf,
    pub step: Step,
    pub events: mpsc::Receiver<Event>,
    input: Option<ChildStdin>,
    /// Not held in a job like other helpers, since ending one would also close a browser it opened.
    child: Arc<Mutex<Child>>,
}
impl Drop for SignIn {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Only Antigravity asks for a code. See `providers::separate_antigravity`.
pub fn wants_code(provider: Provider) -> bool {
    provider == Provider::Antigravity
}

/// The Google address in a line of CLI output. Nothing else is ever opened.
fn page(line: &str) -> Option<&str> {
    let url = line.trim();
    let safe = |c: char| c.is_ascii_graphic() && !"\"'<>\\^`{|}".contains(c);
    (url.starts_with("https://accounts.google.com/") && url.chars().all(safe)).then_some(url)
}

fn failure(output: &str) -> String {
    if output.contains("token exchange failed") {
        return "That code did not work. Try again, and paste the new code the browser shows."
            .into();
    }
    let line = output.lines().rev().find_map(|l| {
        let (_, reason) = l.split_once("Error: ").or(l.split_once("error: "))?;
        Some(reason.trim().chars().take(160).collect::<String>())
    });
    line.unwrap_or_else(|| "The sign-in ended before it finished.".into())
}

impl SignIn {
    /// `notify` is called from other threads whenever `events` has something new.
    pub fn start(
        provider: Provider,
        profile: PathBuf,
        notify: impl Fn() + Clone + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = providers::login(provider, &profile)?
            .spawn()
            .map_err(|_| "Could not start the provider CLI")?;
        let input = child.stdin.take();
        let pipes: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().unwrap()),
            Box::new(child.stderr.take().unwrap()),
        ];
        let (tx, events) = mpsc::channel();
        let output = Arc::new(Mutex::new(String::new()));
        for pipe in pipes {
            let (tx, notify, output) = (tx.clone(), notify.clone(), output.clone());
            thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    if wants_code(provider) {
                        if let Some(url) = page(&line) {
                            let _ = tx.send(Event::Page(url.into()));
                            notify();
                        }
                    }
                    *output.lock().unwrap() += &(line + "\n");
                }
            });
        }
        let child = Arc::new(Mutex::new(child));
        let watched = child.clone();
        // Waits for the CLI itself. A browser it opened can hold its output open for hours.
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(200));
            let status = watched.lock().unwrap().try_wait();
            let result = match status {
                Ok(None) => continue,
                Ok(Some(s)) if s.success() => Ok(()),
                _ => {
                    thread::sleep(Duration::from_millis(200));
                    Err(failure(&output.lock().unwrap()))
                }
            };
            let _ = tx.send(Event::Done(result));
            notify();
            return;
        });
        Ok(Self {
            provider,
            profile,
            step: if wants_code(provider) {
                Step::Opening
            } else {
                Step::Browser
            },
            events,
            input,
            child,
        })
    }

    pub fn submit(&mut self, code: &str) {
        let code = code.trim();
        if code.is_empty() || self.step != Step::Code {
            return;
        }
        if let Some(mut input) = self.input.take() {
            // Dropping the pipe afterwards means a refused code ends the CLI instead of hanging it.
            let _ = writeln!(input, "{code}");
            self.step = Step::Checking;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_google_sign_in_pages_are_opened() {
        let url = "https://accounts.google.com/o/oauth2/auth?a=b&redirect_uri=https%3A%2F%2Fx";
        assert_eq!(page(&format!("  {url}\r")), Some(url));
        for bad in [
            "https://accounts.google.com.evil.example/",
            "https://example.com/",
            "http://accounts.google.com/",
            "https://accounts.google.com/a b",
            "https://accounts.google.com/\"&calc",
            "Open this URL in a browser to sign in with Google:",
        ] {
            assert_eq!(page(bad), None, "{bad}");
        }
    }
    #[test]
    fn failures_are_explained() {
        let refused = "E1227 x] unifiedOAuth: token exchange failed\nError: token exchange failed: oauth2: \"invalid_grant\"\n";
        assert!(failure(refused).starts_with("That code did not work"));
        assert_eq!(failure("noise\nError: port in use\n"), "port in use");
        assert_eq!(failure(""), "The sign-in ended before it finished.");
    }
}
