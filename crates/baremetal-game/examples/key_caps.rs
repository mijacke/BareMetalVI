//! Writes every key cap as an SVG picture, to look at the letters without the title. It holds our own drawing and a
//! font of the Mac. `cargo run -p baremetal-game --example key_caps -- <outside the repo>/key-caps.svg [letters]`,
//! where the letters are the 26 that the keyboard prints at A to Z.

#[cfg(target_os = "macos")]
fn main() {
    use baremetal_game::prompts;

    let mut arguments = std::env::args().skip(1);
    let out = arguments.next().expect("the picture's path");
    if let Some(letters) = arguments.next() {
        let letters = letters.as_bytes().try_into().expect("26 letters");
        prompts::use_printed_letters(letters);
    }
    let (sheet, missing) = prompts::census::key_cap_sheet();
    std::fs::write(&out, sheet).expect("a writable path");
    println!(
        "{out}: {} labels without a letter: {missing:?}",
        missing.len()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("the letters are read from the Mac's fonts");
}
