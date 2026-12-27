//! Command-line parsing.

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Daemon {
        reveal: bool,
    },
    Toggle,
    Show,
    Hide,
    About,
    Exit,
    /// `None` asks for the current state.
    Autostart(Option<bool>),
    RenderPopover {
        out: String,
        sample: String,
        scale: f32,
    },
    RenderAbout {
        out: String,
        scale: f32,
    },
    Help,
    Version,
}

const SAMPLES: [&str; 4] = ["default", "holiday", "offline", "many"];

/// Parses the arguments that follow the program name.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    let mut command = None;
    let mut popover_out = None;
    let mut about_out = None;
    let mut sample = "default".to_string();
    let mut scale = 1.0f32;

    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (arg.clone(), None),
        };
        let takes_value = matches!(
            name.as_str(),
            "--render-popover" | "--render-about" | "--sample" | "--scale" | "--autostart"
        );
        if inline.is_some() && !takes_value {
            return Err(format!("{name} does not take a value"));
        }
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let next_command = match name.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" => return Ok(Command::Version),
            "--toggle" => Command::Toggle,
            "--show" => Command::Show,
            "--hide" => Command::Hide,
            "--about" => Command::About,
            "--exit" => Command::Exit,
            "--reveal" | "--after-install" => Command::Daemon { reveal: true },
            "--autostart" => {
                let given = inline
                    .clone()
                    .or_else(|| args.next_if(|v| !v.starts_with('-')));
                Command::Autostart(match given.as_deref() {
                    None | Some("status") => None,
                    Some("on" | "true" | "1") => Some(true),
                    Some("off" | "false" | "0") => Some(false),
                    Some(other) => return Err(format!("invalid --autostart value: {other}")),
                })
            }
            "--render-popover" => {
                popover_out = Some(value()?);
                continue;
            }
            "--render-about" => {
                about_out = Some(value()?);
                continue;
            }
            "--sample" => {
                sample = value()?;
                if !SAMPLES.contains(&sample.as_str()) {
                    return Err(format!("unknown sample: {sample}"));
                }
                continue;
            }
            "--scale" => {
                scale = value()?
                    .parse()
                    .ok()
                    .filter(|s| (0.5..=4.0).contains(s))
                    .ok_or("--scale must be a number from 0.5 to 4")?;
                continue;
            }
            _ => return Err(format!("unknown argument: {arg}")),
        };
        if command.replace(next_command).is_some() {
            return Err("only one command can be given".to_string());
        }
    }

    if let Some(out) = popover_out {
        return Ok(Command::RenderPopover { out, sample, scale });
    }
    if let Some(out) = about_out {
        return Ok(Command::RenderAbout { out, scale });
    }
    Ok(command.unwrap_or(Command::Daemon { reveal: false }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn commands() {
        assert_eq!(run(""), Ok(Command::Daemon { reveal: false }));
        assert_eq!(run("--toggle"), Ok(Command::Toggle));
        assert_eq!(run("--reveal"), Ok(Command::Daemon { reveal: true }));
        assert_eq!(run("--autostart"), Ok(Command::Autostart(None)));
        assert_eq!(run("--autostart off"), Ok(Command::Autostart(Some(false))));
        assert_eq!(run("--autostart=on"), Ok(Command::Autostart(Some(true))));
    }

    #[test]
    fn render_options_in_any_order() {
        let expected = Ok(Command::RenderAbout {
            out: "a.png".into(),
            scale: 2.0,
        });
        assert_eq!(run("--scale 2 --render-about a.png"), expected);
        assert_eq!(run("--render-about=a.png --scale=2"), expected);
    }

    #[test]
    fn rejects_bad_input() {
        for line in [
            "--nope",
            "--autostart maybe",
            "--scale 0",
            "--scale 1000",
            "--scale NaN",
            "--sample x",
            "--render-popover",
            "--show --hide",
            "--toggle=1",
        ] {
            assert!(run(line).is_err(), "{line} was accepted");
        }
    }
}
