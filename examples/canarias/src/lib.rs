pub mod bot;
pub mod compare;
pub mod quality;
pub mod support;

pub fn run_child_bot_if_requested() -> Option<i32> {
    std::env::var_os(compare::CHILD_BOT_ENV)?;
    use clap::Parser;
    let args = match bot::BotArgs::try_parse_from(
        std::iter::once(std::ffi::OsString::from("bot")).chain(std::env::args_os().skip(1)),
    ) {
        Ok(args) => args,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return Some(code);
        }
    };
    Some(match bot::run_bot_stdout(&args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    })
}
