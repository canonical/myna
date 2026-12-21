//! Model catalog rows, language recommendations, and Speech Models installs.

use std::path::Path;
use std::rc::Rc;

use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ui;
use myna_control::command::CancellationToken;
use myna_control::domain::BackendIdentity;
use myna_control::downloads::{DownloadSize, Downloads};
use myna_control::graphs_view;
use myna_control::model_family::{
    Coverage, Named, Recommendation, coverage, coverage_cell, coverage_columns, coverage_count,
    coverage_summary, families_recommended_first, model_family, recommendation,
    recommendation_label, recommended_first,
};
use myna_control::onboarding::{ModelOffer, family_offer};
use myna_control::runtime::PackageRuntime;

use super::apply::{system_error_details, system_failure_summary};
use super::{BackendUi, Role, glib_sleep};

/// GTK 4.14 reads out as nothing, so the rows say it instead.
pub(super) fn model_description(parts: &[Option<&str>]) -> Option<String> {
    let parts: Vec<&str> = parts
        .iter()
        .copied()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

pub(super) fn recommended_pill() -> gtk::Label {
    gtk::Label::builder()
        .label(gettextrs::gettext("Recommended"))
        .valign(gtk::Align::Center)
        .css_classes(["recommended-pill"])
        .build()
}

/// Shows `named` on `label`, each language name shaped as that language.
pub(super) fn set_named(label: &gtk::Label, named: &Named) {
    label.set_label(&named.text);
    let attributes = gtk::pango::AttrList::new();
    for (range, endonym) in &named.names {
        let Some(code) = endonym.pango_language() else {
            continue;
        };
        let mut language = gtk::pango::AttrLanguage::new(&gtk::pango::Language::from_string(code));
        language.set_start_index(u32::try_from(range.start).unwrap_or(u32::MAX));
        language.set_end_index(u32::try_from(range.end).unwrap_or(u32::MAX));
        attributes.insert(language);
    }
    label.set_attributes(Some(&attributes));
}

/// `named` as Pango markup, each language name tagged with its language.
fn named_markup(named: &Named) -> String {
    use std::fmt::Write as _;
    let escape = |text: &str| glib::markup_escape_text(text).to_string();
    let mut markup = String::new();
    let mut at = 0;
    for (range, endonym) in &named.names {
        markup.push_str(&escape(named.text.get(at..range.start).unwrap_or_default()));
        let name = escape(named.text.get(range.clone()).unwrap_or_default());
        match endonym.pango_language() {
            Some(code) => {
                let _written = write!(markup, "<span lang=\"{code}\">{name}</span>");
            }
            None => markup.push_str(&name),
        }
        at = range.end;
    }
    markup.push_str(&escape(named.text.get(at..).unwrap_or_default()));
    markup
}

/// A flat info button that opens `family`'s full language list, built
/// afresh each time for the language `user_language` then returns. Its
/// summary is the tooltip and accessible name. Its own image child keeps
/// GTK from drawing a dropdown arrow.
pub(super) fn languages_button(
    family: myna_core::language::ModelFamily,
    user_language: impl Fn() -> Option<String> + 'static,
) -> gtk::MenuButton {
    let icon =
        gio::ThemedIcon::from_names(&["info-outline-symbolic", "dialog-information-symbolic"]);
    let button = gtk::MenuButton::builder()
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .child(&gtk::Image::from_gicon(&icon))
        .build();
    button.set_create_popup_func(move |button| {
        let coverage = coverage(family, user_language().as_deref());
        button.set_popover(Some(&languages_popover(&coverage)));
    });
    show_languages(&button, family, None);
    button
}

fn show_languages(
    button: &gtk::MenuButton,
    family: myna_core::language::ModelFamily,
    user_language: Option<&str>,
) {
    let summary = coverage_summary(&coverage(family, user_language));
    button.set_tooltip_markup(Some(&named_markup(&summary)));
    // Otherwise the name takes in the open popover's text too. It says what
    // the button holds, not only the summary, which reads as a value.
    // TRANSLATORS: names a button listing a model's languages; {languages} is a summary such as "English, Deutsch +23".
    let frame = gettextrs::gettext("Languages: {languages}");
    button.update_property(&[gtk::accessible::Property::Label(
        &frame.replace("{languages}", &summary.text),
    )]);
}

fn languages_popover(coverage: &Coverage) -> gtk::Popover {
    let count = coverage.languages.len();
    let columns = coverage_columns(count);
    let names = gtk::Grid::builder()
        .css_classes(["language-columns"])
        .row_homogeneous(true)
        .row_spacing(6)
        .column_spacing(24)
        .build();
    for (index, endonym) in coverage.languages.iter().enumerate() {
        let label = gtk::Label::builder().xalign(0.0).build();
        set_named(&label, &Named::of(*endonym));
        if index == 0 && coverage.user_first {
            label.add_css_class("heading");
            label.add_css_class("accent");
            label.update_property(
                &[gtk::accessible::Property::Description(&gettextrs::gettext(
                    "Your language",
                ))],
            );
        }
        let (column, row) = coverage_cell(index, count, columns);
        names.attach(
            &label,
            i32::try_from(column).unwrap_or(i32::MAX),
            i32::try_from(row).unwrap_or(i32::MAX),
            1,
            1,
        );
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    content.append(
        &gtk::Label::builder()
            .label(coverage_count(coverage))
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    content.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(320)
            .child(&names)
            .build(),
    );
    gtk::Popover::builder().child(&content).build()
}

type InstallFamily = Rc<dyn Fn(myna_core::language::ModelFamily)>;

/// Runs its action once the user has had their say about removing the model
/// with the snap name: the Plugins page names the setups that use it.
pub type AskRemove = Rc<dyn Fn(&str, TakesOver, Box<dyn FnOnce()>)>;

/// What Myna runs on once a model is removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakesOver {
    /// What it runs on now: the model removed is another.
    Unchanged,
    /// Another installed model, by its name.
    Model(String),
    /// Nothing: it was the only one installed.
    Nothing,
}

/// What the Speech Models list shows: the families, the recommended
/// one and the language it is recommended for.
#[derive(Clone, PartialEq)]
pub(super) struct InstallOffer {
    families: Vec<myna_core::language::ModelFamily>,
    recommended: Option<myna_core::language::ModelFamily>,
    user_language: Option<String>,
    spoken_language: Option<String>,
    downloads: Downloads,
}

impl InstallOffer {
    /// The subtitle of `family` while it is offered.
    fn subtitle(&self, family: myna_core::language::ModelFamily) -> String {
        offer_subtitle(
            model_family(family.snap_name()).description.as_deref(),
            family_offer(family, &self.downloads, self.spoken_language.as_deref()),
        )
    }

    /// Whether `other` differs in no more than what its subtitles say.
    fn same_rows(&self, other: &Self) -> bool {
        self.families == other.families
            && self.recommended == other.recommended
            && self.user_language == other.user_language
    }
}

/// A family's row, its install control and its remove button.
struct OfferedRow {
    family: myna_core::language::ModelFamily,
    row: adw::ActionRow,
    control: ui::InstallControl,
    remove: gtk::Button,
    /// The subtitle while it is offered, with its download size, and once
    /// it is installed, without.
    subtitles: (String, String),
    /// Its recommendation, when it carries one.
    pill: Option<String>,
}

impl OfferedRow {
    /// Say what `family` takes while it is `installed`, its download size
    /// while it is not.
    fn describe(&self, installed: bool) {
        let subtitle = if installed {
            let snap = self.family.snap_name();
            let resources = graphs_view::resources(
                graphs_view::disk_in_use(Path::new(SNAP_FILES), snap),
                graphs_view::memory_in_use(Path::new(crate::graphs_ui::CGROUPS), snap),
            );
            format!("{}\n{resources}", self.subtitles.1)
                .trim()
                .to_owned()
        } else {
            self.subtitles.0.clone()
        };
        if self.row.subtitle().as_deref() == Some(&subtitle) {
            return;
        }
        self.row.set_subtitle(&subtitle);
        if let Some(description) = model_description(&[Some(&subtitle), self.pill.as_deref()]) {
            self.row
                .update_property(&[gtk::accessible::Property::Description(&description)]);
        }
    }
}

/// Where snapd keeps every revision of its snaps and components.
const SNAP_FILES: &str = "/var/lib/snapd/snaps";

/// The Speech Models list while a Plugins page shows it.
pub(super) struct OpenSpeechModels {
    group: glib::WeakRef<ui::SpeechModels>,
    /// What its rows show.
    shown: InstallOffer,
    rows: Vec<OfferedRow>,
}

/// Where installing a family stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModelInstall {
    /// snapd is installing it: its polkit prompt may still be open, and the
    /// percentage appears once a download announces its size.
    Running(Option<u8>),
    /// snapd is done; the row waits for a discovery that shows it.
    Confirming,
}

/// How often an install's change is read for its progress.
pub(super) const FOLLOW_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// a remove button that hands it to `remove`.
#[expect(
    clippy::needless_pass_by_value,
    reason = "UI helper clones Rc callbacks into per-row signal handlers"
)]
fn offer_install(
    list: &ui::SpeechModels,
    offer: &InstallOffer,
    install: InstallFamily,
    remove: InstallFamily,
) -> Vec<OfferedRow> {
    let InstallOffer {
        families,
        recommended,
        user_language,
        ..
    } = offer;
    let recommended = *recommended;
    let mut offered = Vec::new();
    // Every row's status and action columns are as wide as the widest, so
    // each lines up down the list whichever of its parts shows.
    let statuses = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    let actions = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
    for &family in families {
        let shown = model_family(family.snap_name());
        let row = adw::ActionRow::builder()
            .title(&shown.name)
            .use_markup(false)
            .build();
        let subtitle = offer.subtitle(family);
        row.set_subtitle(&subtitle);
        let pill = (recommended == Some(family)).then(|| {
            let pill = recommended_pill();
            set_named(
                &pill,
                &recommendation_label(family, user_language.as_deref()),
            );
            pill
        });
        let languages = languages_button(family, {
            let user_language = user_language.clone();
            move || user_language.clone()
        });
        show_languages(&languages, family, user_language.as_deref());
        row.add_prefix(&languages);
        let control = ui::InstallControl::new();
        control.set_halign(gtk::Align::End);
        control.set_orientation(gtk::Orientation::Vertical);
        statuses.add_widget(&control.status());
        actions.add_widget(&control.actions());
        place_ends(&row, &control, pill.as_ref());
        control.button().connect_clicked({
            let install = Rc::clone(&install);
            move |_| install(family)
        });
        let remove_button = gtk::Button::builder()
            .label(gettextrs::gettext("Remove"))
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .width_request(120)
            .css_classes(["destructive-action"])
            .visible(false)
            .build();
        // TRANSLATORS: the Remove button's name to assistive technology; {model} is a model family, such as "Whisper".
        let what = gettextrs::gettext("Remove {model}").replace("{model}", &shown.name);
        crate::processing_ui::name_button(&remove_button, &what);
        remove_button.connect_clicked({
            let remove = Rc::clone(&remove);
            move |_| remove(family)
        });
        control.actions().append(&remove_button);
        row.reset_relation(gtk::AccessibleRelation::DescribedBy);
        let pill_text = pill.as_ref().map(gtk::Label::label);
        if let Some(description) = model_description(&[Some(&subtitle), pill_text.as_deref()]) {
            row.update_property(&[gtk::accessible::Property::Description(&description)]);
        }
        offered.push(OfferedRow {
            family,
            row,
            control,
            remove: remove_button,
            subtitles: (subtitle, shown.description.clone().unwrap_or_default()),
            pill: pill_text.map(Into::into),
        });
    }
    list.replace_rows(offered.iter().map(|offered| offered.row.clone()).collect());
    offered
}

/// Lay out `row`'s pill and `end`, the status over the action when narrow.
fn place_ends(row: &adw::ActionRow, end: &ui::InstallControl, pill: Option<&gtk::Label>) {
    let ends: Vec<gtk::Widget> = pill
        .map(|pill| pill.clone().upcast())
        .into_iter()
        .chain([end.clone().upcast()])
        .collect();
    let end = end.downgrade();
    ui::narrow::stack_when_narrow(row, &ends, move |narrow| {
        if let Some(end) = end.upgrade() {
            end.set_orientation(if narrow {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
        }
    });
}

/// An offered family's subtitle: what it is good at, then what installing it
/// downloads, on a line of its own whether or not the store has said, so the
/// list does not move when it does.
pub(super) fn offer_subtitle(description: Option<&str>, offer: ModelOffer) -> String {
    // Where nothing downloads, a size says nothing.
    if !ui::capabilities::can_install_providers() {
        return description.unwrap_or_default().to_owned();
    }
    let size = crate::onboarding_ui::size_text(offer.size);
    description.map_or_else(|| size.clone(), |what| format!("{what}\n{size}"))
}

impl BackendUi {
    /// Runs `read` off the main thread, since the system reader may block on
    /// the system bus, and recommends a model once it answers.
    pub(crate) fn read_preferred_languages(
        self: &Rc<Self>,
        read: impl FnOnce() -> Vec<String> + Send + 'static,
    ) {
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let languages = gio::spawn_blocking(read).await;
            if let (Some(ui), Ok(languages)) = (ui.upgrade(), languages) {
                ui.set_preferred_languages(languages);
            }
        });
    }

    pub(crate) fn set_preferred_languages(&self, languages: Vec<String>) {
        *self.preferred_languages.borrow_mut() = Some(languages);
        self.render_models();
    }

    /// Tell the setups' model chips; keep an open Speech Models list current.
    pub(super) fn render_models(&self) {
        self.sync_backend_streams();
        self.sync_speech_models();
        if let Some(changed) = self.models_changed.borrow().as_ref() {
            changed();
        }
    }

    /// Call `changed` whenever the models, the one in use or a switch change.
    pub fn on_models_changed(&self, changed: impl Fn() + 'static) {
        *self.models_changed.borrow_mut() = Some(Box::new(changed));
    }

    /// The recommendation among the installed models, once the language is
    /// known.
    pub(super) fn recommendation(&self) -> Option<Recommendation> {
        let snapshot = self.active_backend.snapshot();
        self.preferred_languages
            .borrow()
            .as_deref()
            .map(|preferred| recommendation(preferred, snapshot.backends()))
    }

    /// The language the recommendation is for, once it is known.
    pub(super) fn user_language(&self) -> Option<String> {
        self.preferred_languages
            .borrow()
            .as_deref()
            .and_then(myna_core::language::user_language)
    }

    /// An explicit spoken language overrides the desktop's language.
    /// Automatic detection needs a model covering more than English.
    fn install_language(&self) -> Option<String> {
        match self
            .client_settings
            .as_ref()
            .and_then(|settings| settings.shown_value(myna_settings::settings::KEY_LANGUAGE))
        {
            Some(myna_control::domain::ClientSettingValue::Text(language))
                if !language.is_empty() =>
            {
                myna_core::language::user_language(&[language])
            }
            _ => self.user_language(),
        }
    }

    /// Every family, the recommended one not yet installed first.
    fn install_offer(&self) -> InstallOffer {
        let recommended = self.recommendation().and_then(|found| found.better);
        InstallOffer {
            families: families_recommended_first(recommended),
            recommended,
            user_language: self.user_language(),
            spoken_language: self.install_language(),
            downloads: self.downloads.borrow().clone(),
        }
    }

    fn install_callback(&self) -> InstallFamily {
        let ui = std::rc::Weak::clone(&self.this);
        Rc::new(move |family| {
            if let Some(ui) = ui.upgrade() {
                ui.install_family(family);
            }
        })
    }

    fn remove_callback(&self) -> InstallFamily {
        let ui = std::rc::Weak::clone(&self.this);
        Rc::new(move |family| {
            let Some(ui) = ui.upgrade() else { return };
            let ask = ui.ask_remove.borrow().clone();
            let confirmed = {
                let ui = Rc::downgrade(&ui);
                Box::new(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.remove_family(family);
                    }
                })
            };
            match ask {
                Some(ask) => ask(family.snap_name(), ui.takes_over(family), confirmed),
                None => confirmed(),
            }
        })
    }

    /// What Myna runs on once `family` is removed.
    fn takes_over(&self, family: myna_core::language::ModelFamily) -> TakesOver {
        if !self.in_use(family) {
            return TakesOver::Unchanged;
        }
        self.successor(family).map_or(TakesOver::Nothing, |next| {
            TakesOver::Model(model_family(next.provider()).name)
        })
    }

    fn in_use(&self, family: myna_core::language::ModelFamily) -> bool {
        self.active_backend
            .chosen()
            .is_some_and(|backend| backend.provider() == family.snap_name())
    }

    /// The model to run on without `family`: the one recommended among the
    /// others installed.
    fn successor(&self, family: myna_core::language::ModelFamily) -> Option<BackendIdentity> {
        let others: Vec<BackendIdentity> = self
            .active_backend
            .snapshot()
            .backends()
            .iter()
            .filter(|backend| {
                backend.provider() != family.snap_name() && self.installing(backend).is_none()
            })
            .cloned()
            .collect();
        let recommended = self
            .preferred_languages
            .borrow()
            .as_deref()
            .and_then(|preferred| recommendation(preferred, &others).installed);
        recommended_first(&others, recommended).into_iter().next()
    }

    /// The Speech Models list, one row per family to install or remove,
    /// kept current while it lives. `ask` is told before a removal.
    pub(super) fn speech_models(self: &Rc<Self>, ask: AskRemove) -> ui::SpeechModels {
        *self.ask_remove.borrow_mut() = Some(ask);
        let list = ui::SpeechModels::new();
        list.set_description(Some(&gettextrs::gettext(
            "A model loads once, however many setups use it, and lets go of its memory after five minutes unused.",
        )));
        let shown = self.install_offer();
        let rows = offer_install(
            &list,
            &shown,
            self.install_callback(),
            self.remove_callback(),
        );
        *self.speech_models.borrow_mut() = Some(OpenSpeechModels {
            group: list.downgrade(),
            shown,
            rows,
        });
        self.render_installs();
        self.read_sizes();
        self.follow_installs_elsewhere();
        list
    }

    /// Ask the store what each model downloads, until it has said. Without
    /// its answer the rows say it is not known.
    fn read_sizes(self: &Rc<Self>) {
        if !self.downloads.borrow().sizes.is_empty() {
            return;
        }
        let ui = Rc::downgrade(self);
        let runtime = Rc::clone(&self.runtime);
        glib::spawn_future_local(async move {
            let sizes = runtime.download_sizes().await;
            let Some(ui) = ui.upgrade() else {
                return;
            };
            match sizes {
                Ok(sizes) => {
                    ui.downloads.borrow_mut().sizes = sizes;
                    ui.sync_speech_models();
                }
                Err(error) => {
                    glib::g_warning!(crate::LOG_DOMAIN, "no download sizes: {error}");
                }
            }
        });
    }

    /// Keeps the Speech Models list current, with the recommendation's pill
    /// where it now belongs.
    pub(super) fn sync_speech_models(&self) {
        let wanted = self.install_offer();
        let rebuild = {
            let mut open = self.speech_models.borrow_mut();
            let Some(open) = open.as_mut() else {
                return;
            };
            let same_rows = open.shown.same_rows(&wanted);
            open.shown = wanted.clone();
            if same_rows {
                // A new row would close the language list open on the old one.
                for offered in &mut open.rows {
                    offered.subtitles.0 = wanted.subtitle(offered.family);
                }
                None
            } else {
                open.group.upgrade().map(|list| (list, wanted))
            }
        };
        if let Some((list, wanted)) = rebuild {
            let rows = offer_install(
                &list,
                &wanted,
                self.install_callback(),
                self.remove_callback(),
            );
            if let Some(open) = self.speech_models.borrow_mut().as_mut() {
                open.rows = rows;
            }
        }
        self.render_installs();
    }

    /// Show where each install or removal stands on its row, and tell the
    /// setups' model chips, whose menu says what is installing.
    pub(super) fn render_installs(&self) {
        if let Some(changed) = self.models_changed.borrow().as_ref() {
            changed();
        }
        let open = self.speech_models.borrow();
        let Some(open) = open.as_ref() else {
            return;
        };
        let installs = self.model_installs.borrow();
        let removals = self.model_removals.borrow();
        let running = installs
            .values()
            .any(|install| matches!(install, ModelInstall::Running(_)));
        let snapshot = self.active_backend.snapshot();
        let in_use = self.active_backend.chosen();
        let switching = self.active_backend.switching_to().is_some();
        for offered in &open.rows {
            let install = installs.get(&offered.family).copied();
            let removing = removals.contains(&offered.family);
            offered
                .row
                .update_state(&[gtk::accessible::State::Busy(install.is_some() || removing)]);
            let backend = snapshot
                .backends()
                .iter()
                .find(|backend| backend.provider() == offered.family.snap_name());
            let removable = backend.is_some() && !switching && !removing && install.is_none();
            offered.describe(backend.is_some());
            offered.remove.set_visible(removable);
            offered
                .remove
                .set_sensitive(removable && removals.is_empty());
            match install {
                Some(ModelInstall::Running(percent)) => offered.control.show_installing(percent),
                Some(ModelInstall::Confirming) => offered.control.show_installing(None),
                None if removing => offered.control.show_busy(&gettextrs::gettext("Removing…")),
                None if backend.is_some() && backend == in_use.as_ref() => {
                    offered.control.show_in_use();
                }
                None if backend.is_some() => offered.control.show_installed(),
                None => {
                    let name = model_family(offered.family.snap_name()).name;
                    offered.control.show_offer(
                        &gettextrs::gettext("Install"),
                        // TRANSLATORS: the Install button's name to assistive technology; {model} is a model family, such as "Whisper".
                        &gettextrs::gettext("Install {model}").replace("{model}", &name),
                    );
                    // One snapd install at a time: its prompt covers one request.
                    offered
                        .control
                        .button()
                        .set_sensitive(!running && removals.is_empty());
                }
            }
        }
    }

    /// Remove `family`, which is installed. Another model takes over first
    /// from the one in use, which stays when that fails.
    fn remove_family(self: &Rc<Self>, family: myna_core::language::ModelFamily) {
        if !self.model_removals.borrow().is_empty() {
            return;
        }
        match self.successor(family).filter(|_| self.in_use(family)) {
            Some(next) => {
                self.switch_then(next, Role::Myna, move |ui| ui.remove_snap(family));
            }
            None => self.remove_snap(family),
        }
    }

    /// Remove `family` through snapd as the user: one prompt, and dismissing
    /// it changes nothing.
    fn remove_snap(self: &Rc<Self>, family: myna_core::language::ModelFamily) {
        let snap = family.snap_name();
        self.model_removals.borrow_mut().insert(family);
        self.render_installs();
        let (ui, runtime) = (Rc::downgrade(self), Rc::clone(&self.runtime));
        let follow = myna_control::provider_install::Follow {
            interval: self.follow_interval.get(),
            sleep: &glib_sleep,
            cancellation: self.install_cancellation.clone(),
        };
        glib::spawn_future_local(async move {
            let outcome =
                myna_control::text_install::remove_only(runtime.as_ref(), snap, None, &follow)
                    .await;
            let Some(ui) = ui.upgrade() else { return };
            ui.model_removals.borrow_mut().remove(&family);
            match outcome {
                Ok(()) => {
                    // Left stored, it would keep Myna from the next installed.
                    if ui.myna_model().as_deref() == Some(snap) {
                        ui.set_myna_model("");
                    }
                    ui.trigger_discovery();
                }
                Err(myna_control::ports::SystemConfiguratorError::Cancelled) => {}
                Err(error) => {
                    glib::g_message!(crate::LOG_DOMAIN, "remove: {snap} failed: {error}");
                    // TRANSLATORS: {model} is a model family, such as "Whisper".
                    let heading = gettextrs::gettext("Removing {model} failed")
                        .replace("{model}", &model_family(snap).name);
                    ui.toast_report(
                        heading,
                        system_failure_summary(&error),
                        system_error_details(&error),
                    );
                }
            }
            ui.render_installs();
        });
    }

    /// The install snapd is still running for `backend`'s family, if any.
    pub(super) fn installing(&self, backend: &BackendIdentity) -> Option<ModelInstall> {
        let family = myna_core::language::ModelFamily::from_id(backend.provider())?;
        self.model_installs.borrow().get(&family).copied()
    }

    /// Install `family` through snapd as the user, one at a time, as the
    /// onboarding rows do. Its polkit prompt is the only question:
    /// dismissing it puts the button back silently, a refusal or a failed
    /// change with a toast whose Details open the report.
    fn install_family(self: &Rc<Self>, family: myna_core::language::ModelFamily) {
        let busy = self
            .model_installs
            .borrow()
            .values()
            .any(|install| matches!(install, ModelInstall::Running(_)));
        if busy {
            return;
        }
        self.model_installs
            .borrow_mut()
            .insert(family, ModelInstall::Running(None));
        self.render_installs();
        let offer = family_offer(
            family,
            &self.downloads.borrow(),
            self.install_language().as_deref(),
        );
        self.follow_install(family, move |runtime, follow, report| {
            Box::pin(async move {
                myna_control::provider_install::install(
                    runtime.as_ref(),
                    &offer.install_target(),
                    offer.size.map_or(0, DownloadSize::bytes),
                    &follow,
                    &report,
                )
                .await
            })
        });
    }

    /// Follow an install of a known family that snapd is already running,
    /// started in App Center, a terminal or a window since closed, rather
    /// than offer to start it again or offer its model before it is there:
    /// snapd lists a model's slot before its install is done (#51). One read
    /// of snapd's changes with each discovery and each time the dialog opens.
    pub(super) fn follow_installs_elsewhere(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        let runtime = Rc::clone(&self.runtime);
        glib::spawn_future_local(async move {
            let Ok(changes) = runtime.activity_in_progress(CancellationToken::new()).await else {
                return;
            };
            let Some(ui) = ui.upgrade() else {
                return;
            };
            for &family in myna_core::language::ModelFamily::all() {
                if ui.model_installs.borrow().contains_key(&family) {
                    continue;
                }
                let Some(change) =
                    myna_control::snap_changes::pending_install(&changes, family.snap_name())
                else {
                    continue;
                };
                let change_id = change.id().to_owned();
                ui.model_installs
                    .borrow_mut()
                    .insert(family, ModelInstall::Running(None));
                let offer = family_offer(
                    family,
                    &ui.downloads.borrow(),
                    ui.install_language().as_deref(),
                );
                ui.follow_install(family, move |runtime, follow, report| {
                    Box::pin(async move {
                        myna_control::provider_install::follow_change(
                            runtime.as_ref(),
                            &change_id,
                            offer.size.map_or(0, DownloadSize::bytes),
                            &follow,
                            &report,
                        )
                        .await
                        // Not the user's action, so a failure only puts
                        // Install back.
                        .map_err(|err| {
                            glib::g_warning!(
                                crate::LOG_DOMAIN,
                                "background model install failed: {err:?}"
                            );
                            myna_control::ports::SystemConfiguratorError::Cancelled
                        })
                    })
                });
            }
            ui.render_installs();
        });
    }

    /// Run `run`, an install or the following of one, reporting its progress
    /// on `family`'s row, then rediscover so the model lists.
    fn follow_install<F>(self: &Rc<Self>, family: myna_core::language::ModelFamily, run: F)
    where
        F: FnOnce(
                Rc<dyn PackageRuntime>,
                myna_control::provider_install::Follow<'static>,
                Box<dyn Fn(Option<u8>)>,
            ) -> std::pin::Pin<
                Box<dyn Future<Output = Result<(), myna_control::ports::SystemConfiguratorError>>>,
            > + 'static,
    {
        let ui = Rc::downgrade(self);
        let follow = myna_control::provider_install::Follow {
            interval: self.follow_interval.get(),
            sleep: &glib_sleep,
            cancellation: self.install_cancellation.clone(),
        };
        let report: Box<dyn Fn(Option<u8>)> = Box::new({
            let ui = std::rc::Weak::clone(&ui);
            move |percent| {
                if let Some(ui) = ui.upgrade() {
                    ui.model_installs
                        .borrow_mut()
                        .insert(family, ModelInstall::Running(percent));
                    ui.render_installs();
                }
            }
        });
        let outcome = run(Rc::clone(&self.runtime), follow, report);
        glib::spawn_future_local(async move {
            let outcome = outcome.await;
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let name = model_family(family.snap_name()).name;
            match outcome {
                Ok(()) => {
                    glib::g_message!(
                        crate::LOG_DOMAIN,
                        "install: {} installed",
                        family.snap_name()
                    );
                    ui.model_installs
                        .borrow_mut()
                        .insert(family, ModelInstall::Confirming);
                    ui.trigger_discovery();
                }
                Err(myna_control::ports::SystemConfiguratorError::Cancelled) => {
                    ui.model_installs.borrow_mut().remove(&family);
                }
                Err(error) => {
                    glib::g_message!(
                        crate::LOG_DOMAIN,
                        "install: {} failed: {}",
                        family.snap_name(),
                        error
                    );
                    ui.model_installs.borrow_mut().remove(&family);
                    // TRANSLATORS: {model} is a model family, such as "Whisper".
                    let heading =
                        gettextrs::gettext("Installing {model} failed").replace("{model}", &name);
                    ui.toast_report(
                        heading,
                        system_failure_summary(&error),
                        system_error_details(&error),
                    );
                }
            }
            ui.render_installs();
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::apply::tests::toasts;
    use super::super::page::descendants;
    use super::super::tests::*;
    use super::super::*;
    use super::*;

    fn family(name: &str) -> myna_core::language::ModelFamily {
        myna_core::language::ModelFamily::from_id(&format!("myna-{name}")).unwrap()
    }
    use crate::processing_ui::ModelHub;
    use myna_control::backend_apply::ApplyPreview;
    pub(in super::super) fn model_titles(ui: &BackendUi) -> Vec<String> {
        ModelHub::choices(ui).into_iter().map(|c| c.name).collect()
    }

    /// Each listed model with whether it carries the recommendation.
    pub(in super::super) fn recommended_rows(ui: &BackendUi) -> Vec<(String, bool)> {
        ModelHub::choices(ui)
            .into_iter()
            .map(|c| (c.name, c.best.is_some()))
            .collect()
    }

    /// Each listed model with its recommendation's text.
    pub(in super::super) fn pills(ui: &BackendUi) -> Vec<(String, Option<String>)> {
        ModelHub::choices(ui)
            .into_iter()
            .map(|c| (c.name, c.best))
            .collect()
    }

    /// The models in use.
    fn in_use(ui: &BackendUi) -> Vec<String> {
        ModelHub::choices(ui)
            .into_iter()
            .filter(|c| c.in_use)
            .map(|c| c.name)
            .collect()
    }

    /// What Manage Speech Models says under it.
    pub(in super::super) fn install_hint(ui: &BackendUi) -> Option<String> {
        ModelHub::hint(ui)
    }

    /// The Speech Models list of `ui`, as the Plugins page opens it.
    pub(in super::super) fn open_speech(ui: &Rc<BackendUi>) -> ui::SpeechModels {
        ui.speech_models(Rc::new(|_, _, remove| remove()))
    }

    /// The pill's text when `row` shows one.
    fn shown_pill(row: &adw::ActionRow) -> Option<String> {
        descendants(row.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .find(|label| label.has_css_class("recommended-pill") && label.is_visible())
            .map(|label| label.label().to_string())
    }

    /// Whether Whisper can be chosen, and what its install says while it runs.
    fn whisper_row(ui: &BackendUi) -> (bool, Option<String>) {
        let whisper = ModelHub::choices(ui)
            .into_iter()
            .find(|c| c.snap == "myna-whisper")
            .expect("Whisper listed");
        (whisper.installing.is_none(), whisper.installing)
    }

    pub(in super::super) fn general_ui(connections: Wiring) -> Rc<BackendUi> {
        ui::register_resources();
        let TestUi { ui, .. } = test_ui_with(discovered(connections));
        ui.sync_active_backend();
        ui
    }

    /// The button naming `row`'s languages, when its family is known.
    fn languages_button(row: &adw::ActionRow) -> Option<gtk::MenuButton> {
        descendants(row.upcast_ref())
            .into_iter()
            .find_map(|widget| widget.downcast::<gtk::MenuButton>().ok())
    }

    /// The languages `button` summarises in its tooltip. Its child must be
    /// an image so no arrow is drawn.
    fn summary_of(button: &gtk::MenuButton) -> String {
        assert!(
            button.child().and_downcast::<gtk::Image>().is_some(),
            "an image child, not the arrowed default"
        );
        button
            .tooltip_text()
            .expect("a summary tooltip")
            .to_string()
    }

    fn two_models_for(languages: &[&str]) -> Rc<BackendUi> {
        let ui = general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
        ui.set_preferred_languages(languages.iter().map(ToString::to_string).collect());
        ui
    }

    /// Model Settings opened from the model chip of a setup, `own` naming
    /// its model or none; what the page then shows.

    #[test]
    fn the_recommended_model_sorts_first_with_a_pill() {
        on_gtk_thread(|| {
            assert_eq!(
                recommended_rows(&two_models_for(&["en_US", "en"])),
                [("Parakeet".to_owned(), true), ("Whisper".to_owned(), false)]
            );
            for locale in ["zh_CN", "ja_JP", "ko_KR", "yue"] {
                assert_eq!(
                    recommended_rows(&two_models_for(&[locale])),
                    [
                        ("Whisper".to_owned(), false),
                        ("Parakeet".to_owned(), false)
                    ],
                    "{locale}: FunASR is better and not installed, so no row says best"
                );
            }
            let ui = two_models_for(&["cy_GB"]);
            assert_eq!(
                recommended_rows(&ui),
                [("Whisper".to_owned(), true), ("Parakeet".to_owned(), false)]
            );
            assert_eq!(
                in_use(&ui),
                ["Parakeet"],
                "the connected Parakeet stays chosen"
            );
        });
    }

    const PARAKEET_CONNECTED_TWO_MORE_INSTALLED: Wiring = (
        &["myna-parakeet", "myna-whisper", "myna-fake-backend"],
        &["myna-parakeet"],
    );

    #[test]
    fn the_pill_names_the_user_language_in_itself() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED_TWO_MORE_INSTALLED);
            assert_eq!(
                pills(&ui),
                [
                    ("Fake Backend".to_owned(), None),
                    ("Parakeet".to_owned(), None),
                    ("Whisper".to_owned(), None),
                ],
                "before the language is known"
            );
            ui.set_preferred_languages(vec!["de_DE".to_owned(), "en".to_owned()]);
            assert_eq!(
                pills(&ui),
                [
                    ("Parakeet".to_owned(), Some("Best for Deutsch".to_owned())),
                    ("Fake Backend".to_owned(), None),
                    ("Whisper".to_owned(), None),
                ]
            );
        });
    }

    #[test]
    fn a_model_is_described_by_its_subtitle_then_its_pill() {
        assert_eq!(model_description(&[None, None]), None);
        assert_eq!(model_description(&[Some(""), None]), None);
        assert_eq!(
            model_description(&[Some("Fast"), None]),
            Some("Fast".to_owned())
        );
        assert_eq!(
            model_description(&[None, Some("Recommended")]),
            Some("Recommended".to_owned())
        );
        assert_eq!(
            model_description(&[Some("Fast"), Some("Installing 5%"), Some("Recommended")]),
            Some("Fast\nInstalling 5%\nRecommended".to_owned())
        );
    }

    #[test]
    fn no_pill_until_the_language_is_known() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED_TWO_MORE_INSTALLED);
            let unknown = recommended_rows(&ui);
            assert_eq!(unknown.len(), 3);
            assert!(
                unknown.iter().all(|(_, pill)| !pill),
                "a pill before the language is known: {unknown:?}"
            );
            ui.set_preferred_languages(vec!["en_US".to_owned()]);
            assert_eq!(recommended_rows(&ui)[0], ("Parakeet".to_owned(), true));
            assert_eq!(
                recommended_rows(&ui)
                    .iter()
                    .filter(|(_, pill)| *pill)
                    .count(),
                1
            );
        });
    }

    #[test]
    fn the_language_is_read_off_the_main_thread_then_recommends() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
            let main = std::thread::current().id();
            let (read_on_tx, read_on) = std::sync::mpsc::channel();
            ui.read_preferred_languages(move || {
                let _sent = read_on_tx.send(std::thread::current().id());
                vec!["cy_GB".to_owned()]
            });
            let context = glib::MainContext::default();
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while !recommended_rows(&ui)[0].1 && Instant::now() < deadline {
                context.iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(
                recommended_rows(&ui),
                [("Whisper".to_owned(), true), ("Parakeet".to_owned(), false)]
            );
            assert_ne!(read_on.recv().ok(), Some(main));
        });
    }

    pub(in super::super) const PARAKEET_CONNECTED_EVERY_FAMILY_INSTALLED: Wiring = (
        &[
            "myna-parakeet",
            "myna-whisper",
            "myna-funasr",
            "myna-indicconformer",
            "myna-nemotron",
        ],
        &["myna-parakeet"],
    );

    pub(in super::super) const PARAKEET_CONNECTED_FUNASR_INSTALLED: Wiring =
        (&["myna-parakeet", "myna-funasr"], &["myna-parakeet"]);

    #[test]
    fn install_more_models_hints_a_better_model_for_the_user_language() {
        on_gtk_thread(|| {
            let ui = two_models_for(&["zh_CN"]);
            assert_eq!(
                install_hint(&ui).as_deref(),
                Some("A better model for 中文 is available")
            );
            assert_eq!(install_hint(&two_models_for(&["en_US"])), None);
            let unknown = general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
            assert_eq!(install_hint(&unknown), None, "no hint before the language");
            let dialog = open_speech(&ui);
            assert_eq!(
                offered_rows(&dialog)
                    .iter()
                    .map(|row| (row.title().to_string(), shown_pill(row)))
                    .collect::<Vec<_>>(),
                [
                    ("FunASR".to_owned(), Some("Best for 中文".to_owned())),
                    ("Parakeet".to_owned(), None),
                    ("Whisper".to_owned(), None),
                    ("IndicConformer".to_owned(), None),
                    ("Nemotron".to_owned(), None)
                ],
                "the list keeps the pill on the best family"
            );
            let with_funasr = general_ui(PARAKEET_CONNECTED_FUNASR_INSTALLED);
            with_funasr.set_preferred_languages(vec!["zh_CN".to_owned()]);
            assert_eq!(install_hint(&with_funasr), None);
        });
    }

    /// The install dialog's rows: title, subtitle, whether the pill shows,
    /// and the accessible description.
    pub(in super::super) fn offered(dialog: &ui::SpeechModels) -> Vec<(String, String, bool)> {
        offered_rows(dialog)
            .iter()
            .map(|row| {
                (
                    row.title().to_string(),
                    row.subtitle().unwrap_or_default().to_string(),
                    shown_pill(row).is_some(),
                )
            })
            .collect()
    }

    fn offered_rows(dialog: &ui::SpeechModels) -> Vec<adw::ActionRow> {
        descendants(dialog.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<adw::ActionRow>().ok())
            .collect()
    }

    #[test]
    fn the_speech_models_name_the_user_language_in_itself() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED);
            ui.set_preferred_languages(vec!["ja_JP".to_owned()]);
            let shown: Vec<_> = offered_rows(&open_speech(&ui))
                .iter()
                .map(|row| {
                    (
                        row.title().to_string(),
                        shown_pill(row),
                        languages_button(row).map(|button| summary_of(&button)),
                    )
                })
                .collect();
            assert_eq!(
                shown,
                [
                    (
                        "FunASR".to_owned(),
                        Some("Best for 日本語".to_owned()),
                        Some("日本語, 中文 +2".to_owned())
                    ),
                    (
                        "Parakeet".to_owned(),
                        None,
                        Some("English, Deutsch +23".to_owned())
                    ),
                    (
                        "Whisper".to_owned(),
                        None,
                        Some("日本語, English +97".to_owned())
                    ),
                    ("IndicConformer".to_owned(), None, Some("हिन्दी".to_owned())),
                    (
                        "Nemotron".to_owned(),
                        None,
                        Some("日本語, English +33".to_owned())
                    ),
                ]
            );
        });
    }

    #[test]
    fn the_speech_models_list_every_family_recommended_first_the_installed_without_a_size() {
        on_gtk_thread(|| {
            let whisper = format!(
                "{}\n270\u{a0}MB",
                gettextrs::gettext("Most languages, with uneven accuracy")
            );
            let funasr = format!(
                "{}\n300\u{a0}MB",
                gettextrs::gettext("Best for Chinese, Japanese and Korean")
            );
            let indicconformer = format!("{}\n220\u{a0}MB", gettextrs::gettext("Best for Hindi"));
            let nemotron_en = format!(
                "{}\n850\u{a0}MB",
                gettextrs::gettext("Shows each word as you say it, in 35 languages")
            );
            let nemotron = offer_subtitle(
                model_family("myna-nemotron").description.as_deref(),
                family_offer(
                    family("nemotron"),
                    &myna_control::downloads::testing::plain(),
                    None,
                ),
            );
            let parakeet = (
                "Parakeet".to_owned(),
                gettextrs::gettext("Fastest and most accurate in its 25 languages"),
            );
            let ui = general_ui(PARAKEET_CONNECTED);
            assert_eq!(
                offered(&open_speech(&ui)),
                [
                    (parakeet.0.clone(), parakeet.1.clone(), false),
                    ("Whisper".to_owned(), whisper.clone(), false),
                    ("FunASR".to_owned(), funasr.clone(), false),
                    ("IndicConformer".to_owned(), indicconformer.clone(), false),
                    ("Nemotron".to_owned(), nemotron.clone(), false),
                ],
                "no pill before the language is known"
            );
            ui.set_preferred_languages(vec!["ja_JP".to_owned()]);
            assert_eq!(
                offered(&open_speech(&ui)),
                [
                    ("FunASR".to_owned(), funasr.clone(), true),
                    (parakeet.0.clone(), parakeet.1.clone(), false),
                    ("Whisper".to_owned(), whisper.clone(), false),
                    ("IndicConformer".to_owned(), indicconformer.clone(), false),
                    ("Nemotron".to_owned(), nemotron.clone(), false),
                ]
            );
            ui.set_preferred_languages(vec!["hi_IN".to_owned()]);
            assert_eq!(
                offered(&open_speech(&ui)),
                [
                    ("IndicConformer".to_owned(), indicconformer.clone(), true),
                    (parakeet.0.clone(), parakeet.1.clone(), false),
                    ("Whisper".to_owned(), whisper.clone(), false),
                    ("FunASR".to_owned(), funasr.clone(), false),
                    ("Nemotron".to_owned(), nemotron.clone(), false),
                ],
                "Hindi puts the pill on IndicConformer"
            );
            ui.set_preferred_languages(vec!["en_US".to_owned()]);
            let nemotron = nemotron_en;
            assert_eq!(
                offered(&open_speech(&ui)),
                [
                    (parakeet.0, parakeet.1, false),
                    ("Whisper".to_owned(), whisper, false),
                    ("FunASR".to_owned(), funasr, false),
                    ("IndicConformer".to_owned(), indicconformer, false),
                    ("Nemotron".to_owned(), nemotron, false),
                ],
                "the installed Parakeet keeps the pill on the Dictation tab"
            );
        });
    }

    #[test]
    fn the_speech_models_list_every_family_with_what_it_offers() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED);
            let states = offer_states(&open_speech(&ui));
            assert_eq!(
                states,
                self::states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Install"),
                    ("FunASR", "Install"),
                    ("IndicConformer", "Install"),
                    ("Nemotron", "Install")
                ])
            );
        });
    }

    #[test]
    fn install_and_remove_hand_their_row_family_over() {
        on_gtk_thread(|| {
            let chosen = Rc::new(RefCell::new(Vec::new()));
            let removed = Rc::new(RefCell::new(Vec::new()));
            let dialog = ui::SpeechModels::new();
            let offer = InstallOffer {
                families: vec![family("whisper"), family("funasr")],
                recommended: None,
                user_language: None,
                spoken_language: None,
                downloads: myna_control::downloads::testing::plain(),
            };
            let rows = offer_install(
                &dialog,
                &offer,
                {
                    let chosen = Rc::clone(&chosen);
                    Rc::new(move |family| chosen.borrow_mut().push(family))
                },
                {
                    let removed = Rc::clone(&removed);
                    Rc::new(move |family| removed.borrow_mut().push(family))
                },
            );
            assert!(rows.iter().all(|offered| !offered.row.is_activatable()));
            rows[1].control.button().emit_clicked();
            rows[0].remove.emit_clicked();
            assert_eq!(*chosen.borrow(), [family("funasr")]);
            assert_eq!(*removed.borrow(), [family("whisper")]);
        });
    }

    #[test]
    fn an_offer_says_what_it_downloads() {
        let whisper = family_offer(
            family("whisper"),
            &myna_control::downloads::testing::plain(),
            None,
        );
        assert_eq!(
            offer_subtitle(Some("Most languages, with uneven accuracy"), whisper),
            "Most languages, with uneven accuracy\n270\u{a0}MB"
        );
        let gpu = family_offer(
            family("whisper"),
            &myna_control::downloads::testing::with_nvidia(),
            None,
        );
        assert_eq!(offer_subtitle(None, gpu), "Up to 1.3\u{a0}GB");
    }

    #[test]
    fn a_lone_model_shows_its_pill_only_when_it_is_the_recommendation() {
        on_gtk_thread(|| {
            let ui = general_ui(PARAKEET_CONNECTED);
            ui.set_preferred_languages(vec!["de_DE".to_owned()]);
            assert_eq!(recommended_rows(&ui), [("Parakeet".to_owned(), true)]);
            ui.set_preferred_languages(vec!["ja_JP".to_owned()]);
            assert_eq!(recommended_rows(&ui), [("Parakeet".to_owned(), false)]);
        });
    }

    pub(in super::super) struct InstallMachine {
        repository: Rc<ChangingRepository>,
        answers: RefCell<
            std::collections::VecDeque<
                Result<Option<String>, myna_control::ports::SystemConfiguratorError>,
            >,
        >,
        downloading: std::cell::Cell<Option<u64>>,
        pending: RefCell<Vec<String>>,
        installs: RefCell<Vec<String>>,
        removals: RefCell<Vec<String>>,
        /// The user dismisses a switch's prompt.
        refuses_switch: std::cell::Cell<bool>,
        /// What the store answers; None while it is down.
        sizes: RefCell<Option<myna_control::downloads::StoreSizes>>,
        size_questions: std::cell::Cell<u32>,
    }

    impl InstallMachine {
        pub(in super::super) fn new(repository: Rc<ChangingRepository>) -> Self {
            Self {
                repository,
                answers: RefCell::default(),
                downloading: std::cell::Cell::new(None),
                pending: RefCell::default(),
                installs: RefCell::default(),
                removals: RefCell::default(),
                refuses_switch: std::cell::Cell::new(false),
                sizes: RefCell::default(),
                size_questions: std::cell::Cell::new(0),
            }
        }
    }

    /// A download far larger than any offer, so percentages are snapd's own.
    const DOWNLOAD_UNIT: u64 = 1 << 32;

    #[async_trait::async_trait(?Send)]
    impl PackageRuntime for InstallMachine {
        fn kind(&self) -> myna_control::runtime::RuntimeKind {
            myna_control::runtime::RuntimeKind::Snap
        }

        fn capabilities(&self) -> myna_control::runtime::RuntimeCapabilities {
            myna_control::runtime::RuntimeCapabilities::ALL
        }

        async fn download_sizes(&self) -> Result<myna_control::downloads::StoreSizes, String> {
            self.size_questions.set(self.size_questions.get() + 1);
            self.sizes.borrow().clone().ok_or_else(|| "down".to_owned())
        }

        async fn set_up(
            &self,
            _plan: &myna_control::runtime::SetUpPlan,
            _cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            unreachable!("the settings window never sets up")
        }

        async fn install_provider(
            &self,
            snap: &str,
            _cancellation: CancellationToken,
        ) -> Result<Option<String>, myna_control::ports::SystemConfiguratorError> {
            self.installs.borrow_mut().push(snap.to_owned());
            self.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok(Some(format!("change-{snap}"))))
        }

        async fn remove_provider(
            &self,
            snap: &str,
            _component: Option<&str>,
            _cancellation: CancellationToken,
        ) -> Result<Option<String>, myna_control::ports::SystemConfiguratorError> {
            self.removals.borrow_mut().push(snap.to_owned());
            Ok(Some(format!("change-remove-{snap}")))
        }

        async fn activity(
            &self,
            change_id: &str,
            _cancellation: CancellationToken,
        ) -> Result<myna_control::snap_changes::ChangeInProgress, String> {
            if let Some(snap) = change_id.strip_prefix("change-remove-") {
                let mut machine = self.repository.machine.borrow_mut();
                *machine = match (snap, *machine) {
                    ("myna-parakeet", (_, &["myna-parakeet"])) => (&[], &[]),
                    ("myna-parakeet", _) => (&["myna-whisper"], &["myna-whisper"]),
                    _ => PARAKEET_CONNECTED,
                };
                return myna_control::snap_changes::parse_change(
                    serde_json::json!({"id": change_id, "kind": "remove-snap",
                        "ready": true, "status": "Done", "summary": format!("Remove \"{snap}\" snap")}),
                );
            }
            let snap = change_id.trim_start_matches("change-");
            let change = if let Some(done) = self.downloading.get() {
                serde_json::json!({"id": change_id, "kind": "install-snap",
                    "ready": false, "status": "Doing", "summary": format!("Install \"{snap}\" snap"),
                    "tasks": [{"kind": "download-snap", "status": "Doing",
                        "progress": {"label": snap, "done": done * DOWNLOAD_UNIT, "total": 100 * DOWNLOAD_UNIT}}]})
            } else {
                self.pending.borrow_mut().retain(|pending| pending != snap);
                *self.repository.machine.borrow_mut() = PARAKEET_CONNECTED_WHISPER_INSTALLED;
                serde_json::json!({"id": change_id, "kind": "install-snap",
                    "ready": true, "status": "Done", "summary": format!("Install \"{snap}\" snap")})
            };
            myna_control::snap_changes::parse_change(change)
        }

        async fn activity_in_progress(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<Vec<myna_control::snap_changes::ChangeInProgress>, String> {
            myna_control::snap_changes::parse_changes(serde_json::Value::Array(
                self.pending
                    .borrow()
                    .iter()
                    .map(|snap| {
                        serde_json::json!({"id": format!("change-{snap}"), "kind": "install-snap",
                            "ready": false, "status": "Doing",
                            "summary": format!("Install \"{snap}\" snap from \"latest/edge\" channel")})
                    })
                    .collect(),
            ))
        }

        async fn switch_connection(
            &self,
            plan: &myna_control::active_backend::SwitchPlan,
            _cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            if self.refuses_switch.get() {
                return Err(myna_control::ports::SystemConfiguratorFailure::new(
                    Vec::new(),
                    myna_control::ports::SystemConfiguratorError::Cancelled,
                ));
            }
            assert_eq!(plan.selected().provider(), "myna-whisper");
            *self.repository.machine.borrow_mut() = WHISPER_CONNECTED_PARAKEET_INSTALLED;
            Ok(Vec::new())
        }

        async fn restart_daemon(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            unreachable!("installing never restarts Myna")
        }

        async fn configure_backend(
            &self,
            _preview: &ApplyPreview,
            _cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            unreachable!("installing never configures a model")
        }
    }

    /// General over a Parakeet-only machine whose snapd installs, with the
    /// dialog open.
    fn installing_ui() -> (
        Rc<BackendUi>,
        Rc<InstallMachine>,
        ui::SpeechModels,
        adw::Window,
    ) {
        installing_ui_language(None)
    }

    fn installing_ui_language(
        language: Option<&str>,
    ) -> (
        Rc<BackendUi>,
        Rc<InstallMachine>,
        ui::SpeechModels,
        adw::Window,
    ) {
        ui::register_resources();
        let repository = Rc::new(ChangingRepository {
            machine: RefCell::new(PARAKEET_CONNECTED),
            reads: std::cell::Cell::new(0),
        });
        let snapd = Rc::new(InstallMachine::new(Rc::clone(&repository)));
        let controller = BackendController::new(repository);
        let snapd_dyn = Rc::clone(&snapd);
        let settings = Some({
            use myna_control::ports::ClientSettings;
            let backend = gio::functions::memory_settings_backend_new();
            let settings =
                myna_control::adapters::client_settings::GioClientSettings::open_with_backend(
                    &crate::processing_ui::tests::schema_source(),
                    &backend,
                )
                .unwrap();
            if let Some(language) = language {
                settings
                    .set(
                        myna_settings::settings::KEY_LANGUAGE,
                        myna_control::domain::ClientSettingValue::Text(language.to_owned()),
                    )
                    .unwrap();
            }
            myna_control::myna_settings::MynaSettingsController::load(Rc::new(settings))
        });
        let TestUi { ui, .. } = test_ui_ports_settings(controller, Vec::new(), snapd_dyn, settings);
        ui.observe_spoken_language();
        ui.controller.observe({
            let ui = Rc::downgrade(&ui);
            move |event| {
                if let Some(ui) = ui.upgrade() {
                    ui.on_controller_event(event);
                }
            }
        });
        let window = adw::Window::builder()
            .default_width(800)
            .default_height(600)
            .content(&ui.overlay)
            .build();
        window.present();
        ui.trigger_discovery();
        settle(|| model_titles(&ui) == ["Parakeet"]);
        let dialog = open_speech(&ui);
        (ui, snapd, dialog, window)
    }

    /// Each offered row's title and what its install control shows: the
    /// button's label (bracketed while insensitive), the progress beside
    /// the spinner, or "Installed".
    pub(in super::super) fn offer_states(dialog: &ui::SpeechModels) -> Vec<(String, String)> {
        offered_rows(dialog)
            .iter()
            .map(|row| {
                let control = descendants(row.upcast_ref())
                    .into_iter()
                    .find_map(|widget| widget.downcast::<ui::InstallControl>().ok())
                    .expect("an install control");
                let button = control.button();
                let progress = control.progress();
                let state = if button.is_visible() {
                    let label = button.label().unwrap_or_default().to_string();
                    if button.is_sensitive() {
                        label
                    } else {
                        format!("[{label}]")
                    }
                } else if progress.container.is_visible() {
                    assert!(progress.spinner.is_spinning());
                    progress.label.label().to_string()
                } else if control.installed().is_visible() {
                    "Installed".to_owned()
                } else if control.in_use().is_visible() {
                    "In use".to_owned()
                } else {
                    String::new()
                };
                (row.title().to_string(), state)
            })
            .collect()
    }

    fn click_install(dialog: &ui::SpeechModels, title: &str) {
        let row = offered_rows(dialog)
            .into_iter()
            .find(|row| row.title() == title)
            .expect("an offered row");
        descendants(row.upcast_ref())
            .into_iter()
            .find_map(|widget| widget.downcast::<ui::InstallControl>().ok())
            .expect("an install control")
            .button()
            .emit_clicked();
    }

    fn states(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(title, state)| ((*title).to_owned(), (*state).to_owned()))
            .collect()
    }

    /// A window showing `rows` in Parakeet in use, Whisper installed and the
    /// rest offered, `width` px wide.
    fn lined_up_rows(
        width: i32,
        text_scale: f64,
    ) -> (gtk::Window, ui::SpeechModels, Vec<OfferedRow>) {
        use myna_core::language::ModelFamily;
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "test Xft DPI f64 to GTK i32"
        )]
        let dpi = (96.0 * text_scale * 1024.0) as i32;
        gtk::Settings::default().unwrap().set_gtk_xft_dpi(dpi);
        let list = ui::SpeechModels::new();
        let offer = InstallOffer {
            families: ModelFamily::all().to_vec(),
            recommended: Some(family("funasr")),
            user_language: Some("en".into()),
            spoken_language: Some("en".into()),
            downloads: myna_control::downloads::testing::plain(),
        };
        let nothing: InstallFamily = Rc::new(|_| {});
        let rows = offer_install(&list, &offer, Rc::clone(&nothing), nothing);
        rows[0].control.show_in_use();
        rows[1].control.show_installed();
        for offered in &rows[..2] {
            offered.remove.set_visible(true);
            let used = graphs_view::resources(Some(5_427_462_144), Some(16_000_000));
            offered
                .row
                .set_subtitle(&format!("{}\n{used}", offered.subtitles.1));
        }
        for offered in &rows[2..] {
            offered.control.show_offer("Install", "Install");
        }
        let window = gtk::Window::builder()
            .child(&list)
            .default_width(width)
            .build();
        window.present();
        for _ in 0..10 {
            while glib::MainContext::default().iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if let Some(dir) = crate::processing_ui::tests::shots_dir() {
            crate::processing_ui::tests::save_shot(
                &window,
                &dir.join(format!("speech-models-{width}.png")),
            );
        }
        (window, list, rows)
    }

    /// Where `widget` starts and how wide it is, borders and padding
    /// included, in `list`.
    fn x_of(widget: &impl IsA<gtk::Widget>, list: &ui::SpeechModels) -> (f32, f32) {
        let bounds = widget.compute_bounds(list).expect("a placed widget");
        (bounds.x(), bounds.width())
    }

    #[test]
    fn every_row_starts_with_its_info_button_at_one_x() {
        on_gtk_thread(|| {
            for width in [900, 360] {
                let (window, list, rows) =
                    lined_up_rows(width, if width < 480 { 2.0 } else { 1.0 });
                let xs: Vec<f32> = rows
                    .iter()
                    .map(|offered| {
                        let button = languages_button(&offered.row).expect("a languages button");
                        let first = descendants(offered.row.upcast_ref())
                            .into_iter()
                            .find(|widget| {
                                widget.is::<gtk::Button>()
                                    || widget.is::<gtk::MenuButton>()
                                    || widget.is::<gtk::Label>()
                            })
                            .expect("a first control");
                        assert!(
                            first.is::<gtk::MenuButton>()
                                || first.ancestor(gtk::MenuButton::static_type()).is_some(),
                            "the info button comes before every label and button"
                        );
                        let (x, _) = x_of(&button, &list);
                        let (title_x, _) = x_of(&offered.row.child().unwrap(), &list);
                        assert!(x < title_x + 60.0, "{width} px: at the far left, {x}");
                        x
                    })
                    .collect();
                assert!(
                    xs.iter().all(|x| (*x - xs[0]).abs() < f32::EPSILON),
                    "{width} px: {xs:?}"
                );
                window.destroy();
            }
            gtk::Settings::default().unwrap().set_gtk_xft_dpi(-1);
        });
    }

    #[test]
    fn the_status_and_action_columns_line_up_down_the_list() {
        on_gtk_thread(|| {
            for width in [900, 360] {
                let (window, list, rows) =
                    lined_up_rows(width, if width < 480 { 2.0 } else { 1.0 });
                let statuses: Vec<(f32, f32)> = rows
                    .iter()
                    .map(|offered| x_of(&offered.control.status(), &list))
                    .collect();
                assert!(
                    statuses.iter().all(|status| *status == statuses[0]),
                    "{width} px statuses: {statuses:?}"
                );
                let buttons = [
                    rows[1].remove.clone(),
                    rows[2].control.button(),
                    rows[3].control.button(),
                    rows[4].control.button(),
                ];
                let placed: Vec<(f32, f32)> = buttons.iter().map(|b| x_of(b, &list)).collect();
                #[expect(
                    clippy::as_conversions,
                    clippy::cast_precision_loss,
                    reason = "test widget pixel width to f32"
                )]
                let right = list.width() as f32;
                assert!(
                    placed.iter().all(|one| *one == placed[0]),
                    "{width} px buttons: {placed:?}"
                );
                assert!(placed[0].0 + placed[0].1 <= right);
                // Flush right: the same column holds the empty action of Parakeet.
                let (x, w) = x_of(&rows[0].control.actions(), &list);
                assert_eq!(
                    (x, w),
                    placed[0],
                    "{width} px: Parakeet's empty action column"
                );
                window.destroy();
            }
            gtk::Settings::default().unwrap().set_gtk_xft_dpi(-1);
        });
    }

    #[test]
    fn a_narrow_row_gives_its_text_the_width_and_never_breaks_a_word() {
        on_gtk_thread(|| {
            let (window, list, rows) = lined_up_rows(360, 2.0);
            assert!(
                list.width() <= 360,
                "the rows fit the window: {}",
                list.width()
            );
            for offered in &rows {
                let title = offered.row.title().to_string();
                let labels: Vec<gtk::Label> = descendants(offered.row.upcast_ref())
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
                    .filter(WidgetExt::is_mapped)
                    .collect();
                let title_label = labels
                    .iter()
                    .find(|label| label.label() == title)
                    .expect("the title");
                let column = title_label.parent().expect("the text column");
                let (_, column_width) = x_of(&column, &list);
                let (_, row_width) = x_of(&offered.row, &list);
                assert!(
                    column_width >= 0.6 * row_width,
                    "{title}: text column {column_width} of {row_width}"
                );
                for label in &labels {
                    let text = label.text().to_string();
                    let layout = label.layout();
                    let mut lines = layout.lines_readonly().into_iter().peekable();
                    while let Some(line) = lines.next() {
                        if lines.peek().is_none() {
                            break;
                        }
                        let end = usize::try_from(line.start_index() + line.length()).unwrap();
                        let (before, after) = text.split_at(end);
                        assert!(
                            before.ends_with(char::is_whitespace) || after.starts_with('\n'),
                            "{title}: {text:?} breaks inside a word after {before:?}"
                        );
                    }
                }
            }
            window.destroy();
            gtk::Settings::default().unwrap().set_gtk_xft_dpi(-1);
        });
    }

    #[test]
    fn a_model_rows_end_does_not_expand_and_moves_beside_the_text_once_the_row_is_wide() {
        on_gtk_thread(|| {
            let (window, _list, rows) = lined_up_rows(800, 1.0);
            for offered in &rows {
                let end = &offered.control;
                assert!(!end.compute_expand(gtk::Orientation::Horizontal));
                let parent: gtk::Box = end.parent().and_downcast().expect("a box");
                assert_eq!(
                    parent.orientation(),
                    gtk::Orientation::Horizontal,
                    "a suffix beside the text, not the line under it"
                );
            }
            window.destroy();
        });
    }

    #[test]
    fn remove_is_a_destructive_button() {
        on_gtk_thread(|| {
            use myna_core::language::ModelFamily;
            let list = ui::SpeechModels::new();
            let offer = InstallOffer {
                families: ModelFamily::all().to_vec(),
                recommended: None,
                user_language: Some("en".into()),
                spoken_language: Some("en".into()),
                downloads: myna_control::downloads::testing::plain(),
            };
            let nothing: InstallFamily = Rc::new(|_| {});
            let rows = offer_install(&list, &offer, Rc::clone(&nothing), nothing);
            assert!(rows[0].remove.has_css_class("destructive-action"));
            assert!(!rows[0].remove.has_css_class("flat"));
        });
    }

    #[test]
    fn installing_a_model_shows_its_progress_then_lists_it() {
        on_gtk_thread(|| {
            let (ui, snapd, dialog, window) = installing_ui();
            assert_eq!(
                offer_states(&dialog),
                states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Install"),
                    ("FunASR", "Install"),
                    ("IndicConformer", "Install"),
                    ("Nemotron", "Install")
                ])
            );
            snapd.downloading.set(Some(42));
            click_install(&dialog, "Whisper");
            settle(|| offer_states(&dialog)[1].1 == "Installing 42%");
            assert_eq!(
                offer_states(&dialog),
                states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Installing 42%"),
                    ("FunASR", "[Install]"),
                    ("IndicConformer", "[Install]"),
                    ("Nemotron", "[Install]")
                ]),
                "one install at a time"
            );
            assert_eq!(install_hint(&ui).as_deref(), Some("Installing Whisper 42%"));
            assert_eq!(*snapd.installs.borrow(), ["myna-whisper"]);

            snapd.downloading.set(None);
            settle(|| offer_states(&dialog)[1].1 == "Installed");
            assert_eq!(
                offer_states(&dialog),
                states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Installed"),
                    ("FunASR", "Install"),
                    ("IndicConformer", "Install"),
                    ("Nemotron", "Install")
                ])
            );
            assert_eq!(model_titles(&ui), ["Parakeet", "Whisper"]);
            assert_eq!(install_hint(&ui), None);
            assert!(toasts(&ui).is_empty(), "a success says nothing");
            window.destroy();
        });
    }

    #[test]
    fn unset_spoken_language_installs_nemotron_for_the_desktop_language() {
        on_gtk_thread(|| {
            for (desktop, target) in [
                ("en_US", "myna-nemotron"),
                ("de_DE", "myna-nemotron+model-nemotron-3-5"),
            ] {
                let (ui, snapd, dialog, window) = installing_ui_language(None);
                ui.set_preferred_languages(vec![desktop.to_owned()]);
                click_install(&dialog, "Nemotron");
                settle(|| !snapd.installs.borrow().is_empty());
                assert_eq!(*snapd.installs.borrow(), [target], "{desktop}");
                settle(|| {
                    ui.model_installs
                        .borrow()
                        .values()
                        .all(|state| !matches!(state, ModelInstall::Running(_)))
                });
                window.destroy();
            }
        });
    }

    #[test]
    fn an_open_speech_list_follows_spoken_language_changes() {
        on_gtk_thread(|| {
            let (ui, _snapd, dialog, window) = installing_ui_language(Some("en"));
            let row = offered_rows(&dialog)
                .into_iter()
                .find(|row| row.title() == "Nemotron")
                .unwrap();
            let english = row.subtitle();
            ui.client_settings
                .as_ref()
                .unwrap()
                .set(
                    myna_settings::settings::KEY_LANGUAGE,
                    myna_control::domain::ClientSettingValue::Text("de".to_owned()),
                )
                .unwrap();
            let current_row = || {
                offered_rows(&dialog)
                    .into_iter()
                    .find(|row| row.title() == "Nemotron")
                    .unwrap()
            };
            settle(|| current_row().subtitle() != english);
            let offer = family_offer(
                family("nemotron"),
                &myna_control::downloads::testing::plain(),
                Some("de"),
            );
            assert_eq!(
                current_row().subtitle().as_deref(),
                Some(
                    offer_subtitle(model_family("myna-nemotron").description.as_deref(), offer)
                        .as_str()
                )
            );
            window.destroy();
        });
    }

    #[test]
    fn a_row_says_its_download_size_once_the_store_answers() {
        on_gtk_thread(|| {
            let (ui, snapd, _first, window) = installing_ui();
            assert_eq!(
                snapd.size_questions.get(),
                0,
                "sizes known are not asked for"
            );
            ui.downloads.borrow_mut().sizes.clear();
            let funasr = |dialog: &ui::SpeechModels| {
                offered_rows(dialog)
                    .into_iter()
                    .find(|row| row.title() == "FunASR")
                    .and_then(|row| row.subtitle())
                    .unwrap_or_default()
                    .to_string()
            };
            let description = model_family("myna-funasr").description.unwrap();

            let dialog = open_speech(&ui);
            settle(|| snapd.size_questions.get() == 1);
            assert_eq!(
                funasr(&dialog),
                format!("{description}\nDownload size not known yet"),
                "the store is down"
            );

            snapd
                .sizes
                .replace(Some(myna_control::downloads::testing::plain().sizes));
            let dialog = open_speech(&ui);
            let rows = offered_rows(&dialog);
            let height = || -> Vec<i32> {
                (360..=720)
                    .step_by(20)
                    .map(|width| dialog.measure(gtk::Orientation::Vertical, width).1)
                    .collect()
            };
            let (before, unsized_row) = (height(), funasr(&dialog));
            settle(|| funasr(&dialog) != unsized_row);
            assert_eq!(
                height(),
                before,
                "what is below would move as it is clicked"
            );
            assert!(
                offered_rows(&dialog) == rows,
                "a new row would close the language list open on the old one"
            );
            assert_eq!(
                funasr(&dialog),
                offer_subtitle(
                    Some(&description),
                    family_offer(
                        family("funasr"),
                        &myna_control::downloads::testing::plain(),
                        None
                    )
                )
            );
            assert!(
                funasr(&dialog).ends_with("300\u{a0}MB"),
                "{}",
                funasr(&dialog)
            );
            window.destroy();
        });
    }

    #[test]
    fn choosing_nemotron_for_german_installs_the_sized_multilingual_offer() {
        on_gtk_thread(|| {
            let (ui, snapd, _first, window) = installing_ui_language(Some("de"));
            ui.set_preferred_languages(vec!["en_US.UTF-8".to_owned()]);
            let dialog = open_speech(&ui);
            let row = offered_rows(&dialog)
                .into_iter()
                .find(|row| row.title() == "Nemotron")
                .unwrap();
            let offer = family_offer(
                family("nemotron"),
                &myna_control::downloads::testing::plain(),
                Some("de"),
            );
            assert_eq!(offer.size, Some(DownloadSize::Exact(875_000_000)));
            assert_eq!(
                row.subtitle().as_deref(),
                Some(
                    offer_subtitle(model_family("myna-nemotron").description.as_deref(), offer)
                        .as_str()
                )
            );
            snapd.downloading.set(Some(42));
            click_install(&dialog, "Nemotron");
            settle(|| !snapd.installs.borrow().is_empty());
            assert_eq!(
                *snapd.installs.borrow(),
                ["myna-nemotron+model-nemotron-3-5"]
            );
            snapd.downloading.set(None);
            settle(|| {
                !matches!(
                    ui.model_installs.borrow().get(&offer.family),
                    Some(ModelInstall::Running(_))
                )
            });
            window.destroy();
        });
    }

    #[test]
    fn a_dismissed_prompt_puts_install_back_silently() {
        on_gtk_thread(|| {
            let (ui, snapd, dialog, window) = installing_ui();
            snapd
                .answers
                .borrow_mut()
                .push_back(Err(myna_control::ports::SystemConfiguratorError::Cancelled));
            click_install(&dialog, "FunASR");
            // "In use" comes from a probe of its own, which may answer later.
            settle(|| {
                ui.model_installs.borrow().is_empty() && offer_states(&dialog)[0].1 == "In use"
            });
            assert_eq!(
                offer_states(&dialog),
                states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Install"),
                    ("FunASR", "Install"),
                    ("IndicConformer", "Install"),
                    ("Nemotron", "Install")
                ])
            );
            assert_eq!(toasts(&ui), <[String; 0]>::default());
            window.destroy();
        });
    }

    #[test]
    fn a_refused_install_says_so_with_details() {
        on_gtk_thread(|| {
            let (ui, snapd, dialog, window) = installing_ui();
            snapd.answers.borrow_mut().push_back(Err(
                myna_control::ports::SystemConfiguratorError::request_execution(
                    myna_control::adapters::snap::install::install_request("myna-funasr"),
                    Some(401),
                    "access denied",
                ),
            ));
            click_install(&dialog, "FunASR");
            // "In use" comes from a probe of its own, which may answer later.
            settle(|| !toasts(&ui).is_empty() && offer_states(&dialog)[0].1 == "In use");
            assert_eq!(toasts(&ui), ["Installing FunASR failed", "Details"]);
            assert_eq!(
                offer_states(&dialog),
                states(&[
                    ("Parakeet", "In use"),
                    ("Whisper", "Install"),
                    ("FunASR", "Install"),
                    ("IndicConformer", "Install"),
                    ("Nemotron", "Install")
                ])
            );
            window.destroy();
        });
    }

    fn remove_of(list: &ui::SpeechModels, title: &str) -> gtk::Button {
        let row = offered_rows(list)
            .into_iter()
            .find(|row| row.title() == title)
            .expect("a row");
        descendants(row.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some("Remove"))
            .expect("a Remove button")
    }

    /// Whether `title` can be removed now.
    fn removable(list: &ui::SpeechModels, title: &str) -> bool {
        let button = remove_of(list, title);
        button.is_visible() && button.is_sensitive()
    }

    #[test]
    fn an_installed_model_not_in_use_is_removed_through_snapd() {
        on_gtk_thread(|| {
            let (ui, snapd, list, window) = installing_ui();
            assert!(!removable(&list, "Whisper"), "nothing to remove yet");
            click_install(&list, "Whisper");
            settle(|| model_titles(&ui) == ["Parakeet", "Whisper"]);
            settle(|| removable(&list, "Whisper"));
            remove_of(&list, "Whisper").emit_clicked();
            settle(|| model_titles(&ui) == ["Parakeet"]);
            assert_eq!(*snapd.removals.borrow(), ["myna-whisper"]);
            settle(|| offer_states(&list)[1].1 == "Install");
            assert!(!removable(&list, "Whisper"));
            assert_eq!(offer_states(&list)[0].1, "In use");
            window.destroy();
        });
    }

    type Asked = Rc<RefCell<Vec<TakesOver>>>;

    /// Open the list on Parakeet in use and Whisper installed, recording
    /// what each removal is said to leave Myna on.
    fn asking_ui() -> (
        Rc<BackendUi>,
        Rc<InstallMachine>,
        ui::SpeechModels,
        adw::Window,
        Asked,
    ) {
        let (ui, snapd, list, window) = installing_ui();
        click_install(&list, "Whisper");
        settle(|| model_titles(&ui) == ["Parakeet", "Whisper"]);
        let asked = Asked::default();
        *ui.ask_remove.borrow_mut() = Some({
            let asked = Rc::clone(&asked);
            Rc::new(move |_, takes_over, remove| {
                asked.borrow_mut().push(takes_over);
                remove();
            })
        });
        settle(|| removable(&list, "Parakeet"));
        (ui, snapd, list, window, asked)
    }

    #[test]
    fn another_model_takes_over_before_the_one_in_use_is_removed() {
        on_gtk_thread(|| {
            let (ui, snapd, list, window, asked) = asking_ui();
            remove_of(&list, "Parakeet").emit_clicked();
            settle(|| model_titles(&ui) == ["Whisper"]);
            assert_eq!(*asked.borrow(), [TakesOver::Model("Whisper".to_owned())]);
            assert_eq!(*snapd.removals.borrow(), ["myna-parakeet"]);
            settle(|| offer_states(&list)[1].1 == "In use");

            remove_of(&list, "Whisper").emit_clicked();
            assert_eq!(asked.borrow().last(), Some(&TakesOver::Nothing));
            window.destroy();
        });
    }

    #[test]
    fn the_model_in_use_stays_when_no_other_takes_over() {
        on_gtk_thread(|| {
            let (ui, snapd, list, window, _asked) = asking_ui();
            snapd.refuses_switch.set(true);
            remove_of(&list, "Parakeet").emit_clicked();
            settle(|| removable(&list, "Parakeet"));
            assert_eq!(model_titles(&ui), ["Parakeet", "Whisper"]);
            assert!(snapd.removals.borrow().is_empty());
            assert_eq!(offer_states(&list)[0].1, "In use");
            window.destroy();
        });
    }

    #[test]
    fn the_only_model_can_be_removed() {
        on_gtk_thread(|| {
            let (ui, snapd, list, window) = installing_ui();
            settle(|| removable(&list, "Parakeet"));
            remove_of(&list, "Parakeet").emit_clicked();
            settle(|| model_titles(&ui).is_empty());
            assert_eq!(*snapd.removals.borrow(), ["myna-parakeet"]);
            settle(|| offer_states(&list)[0].1 == "Install");
            window.destroy();
        });
    }

    #[test]
    fn an_install_started_elsewhere_is_followed_not_offered() {
        on_gtk_thread(|| {
            let (ui, snapd, _first, window) = installing_ui();
            snapd.pending.borrow_mut().push("myna-whisper".to_owned());
            snapd.downloading.set(Some(7));
            let dialog = open_speech(&ui);
            settle(|| offer_states(&dialog)[1].1 == "Installing 7%");
            assert!(snapd.installs.borrow().is_empty(), "nothing installs twice");
            snapd.downloading.set(None);
            settle(|| offer_states(&dialog)[1].1 == "Installed");
            window.destroy();
        });
    }

    #[test]
    fn an_install_outlives_its_dialog() {
        on_gtk_thread(|| {
            let (ui, snapd, dialog, window) = installing_ui();
            snapd.downloading.set(Some(3));
            click_install(&dialog, "Whisper");
            settle(|| install_hint(&ui).as_deref() == Some("Installing Whisper 3%"));
            let reopened = open_speech(&ui);
            assert_eq!(offer_states(&reopened)[1].1, "Installing 3%");
            snapd.downloading.set(None);
            settle(|| model_titles(&ui) == ["Parakeet", "Whisper"]);
            window.destroy();
        });
    }

    /// Issue #51: Whisper's slot lists while snapd is still installing it.
    /// Choosing it then disconnected Parakeet and left no model, since snapd
    /// refuses the connect until the install is done. On (re)opening, the
    /// row says it is installing, cannot be chosen, and can once it is done.
    #[test]
    fn a_model_still_installing_shows_its_progress_and_cannot_be_chosen() {
        on_gtk_thread(|| {
            ui::register_resources();
            let repository = Rc::new(ChangingRepository {
                machine: RefCell::new(PARAKEET_CONNECTED_WHISPER_INSTALLED),
                reads: std::cell::Cell::new(0),
            });
            let snapd = Rc::new(InstallMachine::new(Rc::clone(&repository)));
            snapd.pending.borrow_mut().push("myna-whisper".to_owned());
            snapd.downloading.set(Some(23));
            let controller = BackendController::new(repository);
            let snapd_dyn = Rc::clone(&snapd);
            let TestUi { ui, .. } = test_ui_ports(controller, Vec::new(), snapd_dyn);
            ui.controller.observe({
                let ui = Rc::downgrade(&ui);
                move |event| {
                    if let Some(ui) = ui.upgrade() {
                        ui.on_controller_event(event);
                    }
                }
            });
            let window = adw::Window::builder().content(&ui.overlay).build();
            window.present();

            ui.trigger_discovery();
            settle(|| {
                model_titles(&ui) == ["Parakeet", "Whisper"]
                    && whisper_row(&ui).1.as_deref() == Some("Installing 23%")
            });
            let (selectable, shown) = whisper_row(&ui);
            assert_eq!(shown.as_deref(), Some("Installing 23%"));
            assert!(!selectable, "an installing model cannot be chosen");
            assert_eq!(install_hint(&ui).as_deref(), Some("Installing Whisper 23%"));

            // Even asked directly, nothing switches: the fake panics if it does.
            ui.begin_backend_switch(BackendIdentity::new("myna-whisper", "provider"), Role::Myna);
            assert_eq!(ui.active_backend.switching_to(), None);

            snapd.downloading.set(None);
            settle(|| whisper_row(&ui).0);
            let (selectable, shown) = whisper_row(&ui);
            assert_eq!(shown, None);
            assert!(selectable, "chosen like any other once installed");
            assert_eq!(install_hint(&ui), None);
            window.destroy();
        });
    }

    #[test]
    fn a_runtime_that_installs_nothing_lists_the_models_without_install_or_remove() {
        on_gtk_thread(|| {
            let _profile =
                ui::capabilities::scoped(myna_control::runtime::RuntimeCapabilities::READ_ONLY);
            let ui = general_ui(PARAKEET_CONNECTED);
            let dialog = open_speech(&ui);

            let states = offer_states(&dialog);
            assert_ne!(states, []);
            for (title, state) in &states {
                assert!(
                    !state.contains("Install") || state == "Installed",
                    "{title} offers {state:?}"
                );
            }
            for row in offered_rows(&dialog) {
                let control = descendants(row.upcast_ref())
                    .into_iter()
                    .find_map(|widget| widget.downcast::<ui::InstallControl>().ok())
                    .expect("an install control");
                assert!(
                    !control.actions().is_visible(),
                    "{} has actions",
                    row.title()
                );
            }
        });
    }

    #[test]
    fn a_runtime_that_installs_offers_install_on_the_models_not_installed() {
        on_gtk_thread(|| {
            let _profile =
                ui::capabilities::scoped(myna_control::runtime::RuntimeCapabilities::ALL);
            let ui = general_ui(PARAKEET_CONNECTED);
            let states = offer_states(&open_speech(&ui));
            assert!(
                states.iter().any(|(_, state)| state == "Install"),
                "{states:?}"
            );
        });
    }
}
