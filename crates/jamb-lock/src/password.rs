//! Checks the password of the user with PAM, the login system of Linux.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::rc::Rc;

use nonstick::conv::Exchange;
use nonstick::libpam::TransactionBuilder;
use nonstick::{AuthnFlags, ErrorCode, Transaction, conv};

/// The name of the PAM service, which has the file `data/jamb-lock.pam`.
const SERVICE: &str = "jamb-lock";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Wrong,
    /// The system gave a reason, for example that the account is locked for some minutes.
    Reason(String),
}

/// Returns nothing if the password is that of the user of this process. A wrong password takes two seconds on Fedora.
pub fn check(password: &str) -> Result<(), Refusal> {
    let failed = || Refusal::Reason("The password could not be checked".into());
    let user = uzers::get_current_username().ok_or_else(failed)?;
    check_for(&user, password).map_err(|(code, reasons)| match (reasons.last(), code) {
        (Some(reason), _) => Refusal::Reason(reason.clone()),
        (None, ErrorCode::AuthenticationError | ErrorCode::MaxTries) => Refusal::Wrong,
        (None, code) => {
            eprintln!("PAM reported an error: {code}");
            failed()
        }
    })
}

fn check_for(user: &OsStr, password: &str) -> Result<(), (ErrorCode, Vec<String>)> {
    // PAM reads a text until its first NUL, and the library ends the process for one that contains it.
    if password.contains('\0') {
        return Err((ErrorCode::AuthenticationError, Vec::new()));
    }
    let reasons = Rc::new(RefCell::new(Vec::new()));
    let answer = {
        let (password, reasons) = (OsString::from(password), Rc::clone(&reasons));
        conv::conversation_func(move |messages| {
            for message in messages {
                reply(message, &password, &mut reasons.borrow_mut());
            }
        })
    };
    let result = TransactionBuilder::new_with_service(SERVICE).username(user).build(answer);
    let result = result.and_then(|mut transaction| {
        transaction.authenticate(AuthnFlags::empty())?;
        // This ends the count of wrong passwords. An expired password still belongs to the user, who could not change
        // it here, so the result does not matter.
        if let Err(code) = transaction.account_management(AuthnFlags::empty()) {
            eprintln!("The account has a problem: {code}");
        }
        Ok(())
    });
    result.map_err(|code| (code, reasons.take()))
}

/// Answers a question of PAM. Only a hidden one can be that for the password.
fn reply(message: &Exchange<'_>, password: &OsStr, reasons: &mut Vec<String>) {
    match message {
        Exchange::MaskedPrompt(question) => question.set_answer(Ok(password.to_owned())),
        Exchange::Info(text) => {
            reasons.push(text.question().to_string_lossy().trim().to_owned());
            text.set_answer(Ok(()));
        }
        Exchange::Error(text) => {
            reasons.push(text.question().to_string_lossy().trim().to_owned());
            text.set_answer(Ok(()));
        }
        other => other.set_error(ErrorCode::ConversationError),
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// The build container has this user with this password, and the service file of the package.
    const USER: &str = "jamb-test";

    #[test]
    fn only_the_right_password_is_accepted() {
        let user = OsStr::new(USER);
        assert_eq!(check_for(user, "correct horse"), Ok(()));
        // Each of them takes two seconds.
        thread::scope(|scope| {
            for wrong in ["", "correct", "correct horse ", "Correct horse", "correct horse\0"] {
                scope.spawn(move || {
                    let refusal = Err((ErrorCode::AuthenticationError, Vec::new()));
                    assert_eq!(check_for(user, wrong), refusal, "{wrong:?}");
                });
            }
        });
    }

    #[test]
    fn an_unknown_user_has_no_password() {
        assert!(check_for(OsStr::new("jamb-nobody"), "correct horse").is_err());
    }
}
