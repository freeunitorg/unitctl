//! Asking on the terminal which of several running unitd instances to use.

use std::io::{self, BufRead, IsTerminal, Write};

/// How many answers that name no choice are taken before giving up.
const TRIES: usize = 3;

/// Asks on the terminal which of `choices` to use and returns its index.
/// None when stdin or stderr is not a terminal (a script, a pipe, a CI job),
/// so unitctl never waits for an answer that cannot come.  None also when
/// the person gives an empty answer, closes the input or does not name a
/// choice in three answers.
pub(crate) fn choose_on_terminal(question: &str, choices: &[String]) -> Option<usize> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return None;
    }
    choose(question, choices, &mut io::stdin().lock(), &mut io::stderr())
}

fn choose(question: &str, choices: &[String], input: &mut impl BufRead, output: &mut impl Write) -> Option<usize> {
    if choices.is_empty() {
        return None;
    }
    writeln!(output, "{}", question).ok()?;
    for (number, choice) in choices.iter().enumerate() {
        writeln!(output, "  {}) {}", number + 1, choice).ok()?;
    }

    for _ in 0..TRIES {
        write!(output, "Use which one? [1-{}, empty to cancel]: ", choices.len()).ok()?;
        output.flush().ok()?;

        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            // End of input: a newline keeps the shell prompt off our line.
            writeln!(output).ok()?;
            return None;
        }
        let answer = line.trim();
        if answer.is_empty() {
            return None;
        }
        match answer.parse::<usize>() {
            Ok(number) if (1..=choices.len()).contains(&number) => return Some(number - 1),
            _ => writeln!(output, "{:?} is not one of 1-{}.", answer, choices.len()).ok()?,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn ask(answers: &str) -> (Option<usize>, String) {
        let choices = vec![
            "pid 10, control unix:/a".to_string(),
            "pid 20, control unix:/b".to_string(),
        ];
        let mut output = Vec::new();
        let chosen = choose(
            "Several unitd are running:",
            &choices,
            &mut Cursor::new(answers),
            &mut output,
        );
        (chosen, String::from_utf8(output).unwrap())
    }

    #[test]
    fn a_number_picks_its_choice() {
        let (chosen, output) = ask("2\n");
        assert_eq!(chosen, Some(1));
        assert!(
            output.contains("  1) pid 10, control unix:/a\n  2) pid 20, control unix:/b\n"),
            "{}",
            output
        );
    }

    #[test]
    fn a_wrong_answer_asks_again() {
        let (chosen, output) = ask("3\nzwei\n 1 \n");
        assert_eq!(chosen, Some(0));
        assert!(output.contains("\"3\" is not one of 1-2."), "{}", output);
        assert!(output.contains("\"zwei\" is not one of 1-2."), "{}", output);
    }

    #[test]
    fn an_empty_answer_or_the_end_of_input_cancels() {
        assert_eq!(ask("\n2\n").0, None);
        assert_eq!(ask("").0, None);
    }

    #[test]
    fn three_wrong_answers_give_up() {
        assert_eq!(ask("0\n9\nx\n1\n").0, None);
    }
}
