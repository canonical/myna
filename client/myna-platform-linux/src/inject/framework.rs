//! Which input method framework a press types through: fcitx5 while its addon
//! is connected, else `IBus`.

use async_trait::async_trait;

use super::{Activation, InjectError, Injector, Target, TextInputCapabilities};

/// Tries `preferred`, and `fallback` when that cannot be reached or has no
/// focused field, as an fcitx5 running beside the `IBus` a desktop uses has
/// none. Any other answer of `preferred`'s stands: a field it refused must not
/// be tried through another framework.
#[derive(Debug)]
pub struct FrameworkInjector<P, F> {
    preferred: P,
    fallback: F,
}

impl<P: Injector, F: Injector> FrameworkInjector<P, F> {
    pub fn new(preferred: P, fallback: F) -> Self {
        Self {
            preferred,
            fallback,
        }
    }
}

#[async_trait]
impl<P: Injector, F: Injector> Injector for FrameworkInjector<P, F> {
    async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
        match self.preferred.acquire().await {
            Err(InjectError::Unavailable(why)) => {
                myna_core::dbg_log!("inject", "{why}; trying IBus");
                self.fallback.acquire().await
            }
            Err(InjectError::NoTarget) => match self.fallback.acquire().await {
                Err(InjectError::Unavailable(_)) => Err(InjectError::NoTarget),
                answer => answer,
            },
            answer => answer,
        }
    }

    /// What both can do: a press may go either way.
    fn capabilities(&self) -> TextInputCapabilities {
        let (a, b) = (self.preferred.capabilities(), self.fallback.capabilities());
        TextInputCapabilities {
            preedit: a.preedit && b.preedit,
            surrounding_text: a.surrounding_text && b.surrounding_text,
            secure_field_detection: if a.secure_field_detection == b.secure_field_detection {
                a.secure_field_detection
            } else {
                super::Support::Unknown
            },
        }
    }

    fn activation(&self) -> Activation {
        let (preferred, fallback) = (self.preferred.activation(), self.fallback.activation());
        Activation::new(move || {
            preferred.signal();
            fallback.signal();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Answers(Option<InjectError>, bool);

    #[async_trait]
    impl Injector for Answers {
        async fn acquire(&mut self) -> Result<Box<dyn Target>, InjectError> {
            self.1 = true;
            Err(self.0.take().unwrap_or(InjectError::NoTarget))
        }
    }

    async fn acquire_after(preferred: InjectError) -> (InjectError, bool) {
        let mut injector = FrameworkInjector::new(
            Answers(Some(preferred), false),
            Answers(Some(InjectError::FocusLost), false),
        );
        let Err(err) = injector.acquire().await else {
            unreachable!("both refuse")
        };
        (err, injector.fallback.1)
    }

    #[tokio::test]
    async fn an_unreachable_framework_gives_way_to_the_other() {
        let (err, asked) = acquire_after(InjectError::Unavailable("gone".into())).await;
        assert!(matches!(err, InjectError::FocusLost) && asked, "{err:?}");
    }

    #[tokio::test]
    async fn a_framework_with_no_field_gives_way_to_the_other() {
        let (err, asked) = acquire_after(InjectError::NoTarget).await;
        assert!(matches!(err, InjectError::FocusLost) && asked, "{err:?}");
    }

    #[tokio::test]
    async fn a_password_field_is_never_tried_through_the_other_framework() {
        let (err, asked) = acquire_after(InjectError::SecureField).await;
        assert!(matches!(err, InjectError::SecureField) && !asked, "{err:?}");
    }
}
