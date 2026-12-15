#![expect(clippy::print_stdout, reason = "dev example binary")]

//! Each line of stdin with its spoken retractions taken out, for
//! `dev/repair_eval.py`.

fn main() -> std::io::Result<()> {
    for line in std::io::stdin().lines() {
        let line = line?;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let kept: Vec<&str> = tokens
            .iter()
            .zip(myna_core::retraction::keep(&tokens))
            .filter_map(|(token, keep)| keep.then_some(*token))
            .collect();
        println!("{}", kept.join(" "));
    }
    Ok(())
}
