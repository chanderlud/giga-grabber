use crate::app::components::loading_wheel::LoadingWheelWidget;
use crate::app::helpers::{IndexMap, UrlInput, UrlStatus};
use crate::app::screens::{CHECK_ICON, TRASH_ICON};
use crate::app::styles;
use crate::mega_client::MegaClient;
use crate::public_link::PublicLink;
use crate::{MegaFile, fetch_files};
use iced::widget::*;
use iced::{Alignment, Element, Length, Task, clipboard};
use log::error;

#[derive(Debug, Clone)]
pub(crate) enum Message {
    /// trigger clipboard read
    AddUrlClipboard,
    /// clipboard contents received
    GotClipboard(Option<String>),
    /// load files from URL at index
    AddUrl(usize),
    /// load all URLs
    AddAllUrls,
    /// file loading result
    GotFiles(Result<(Vec<MegaFile>, String, usize), (usize, String)>),
    /// URL text input changed
    UrlInput((usize, String)),
    /// add new URL input field
    AddInput,
    /// remove URL input field
    RemoveInput(usize),
}

pub(crate) enum Action {
    None,
    Run(Task<Message>),
    FilesLoaded(ImportedFiles),
    ShowError(String),
}

pub(crate) struct ImportedFiles {
    pub(crate) files: Vec<MegaFile>,
    pub(crate) source_url: String,
}

pub(crate) struct Import {
    url_input: IndexMap<UrlInput>,
}

impl Import {
    pub(crate) fn new() -> Self {
        Self {
            url_input: IndexMap::default(),
        }
    }

    pub(crate) fn clear_loaded_inputs(&mut self) {
        self.url_input
            .data
            .retain(|_, input| input.status != UrlStatus::Loaded);
    }

    pub(crate) fn update(&mut self, message: Message, mega: &MegaClient) -> Action {
        match message {
            Message::AddUrlClipboard => Action::Run(clipboard::read().map(Message::GotClipboard)),
            Message::GotClipboard(contents) => {
                if let Some(input) = contents {
                    let stripped = input.trim();
                    if let Err(error) = PublicLink::parse(stripped) {
                        Action::ShowError(format!("Invalid URL: {error}"))
                    } else {
                        // create new url input with url as value
                        let index = self.url_input.insert(UrlInput {
                            value: stripped.to_string(),
                            status: UrlStatus::None,
                        });

                        // load the url
                        Action::Run(Task::perform(async move { index }, Message::AddUrl))
                    }
                } else {
                    Action::ShowError("Clipboard is empty".to_string())
                }
            }
            Message::AddUrl(index) => {
                // get input from index
                if let Some(input) = self.url_input.get_mut(index) {
                    // check if url is valid
                    match PublicLink::parse(&input.value) {
                        Err(_) => {
                            input.status = UrlStatus::Invalid;
                            Action::None
                        }
                        Ok(link) => match input.status {
                            // dont do anything if url is already loading or loaded
                            UrlStatus::Loading | UrlStatus::Loaded => Action::None,
                            _ => {
                                input.status = UrlStatus::Loading; // set status to loading
                                let mega = MegaClient::clone(mega);
                                let source_url = input.value.trim().to_string();

                                Action::Run(Task::perform(
                                    async move {
                                        match fetch_files(&mega, &link).await {
                                            Ok(files) => Ok((files, source_url, index)),
                                            Err(error) => {
                                                error!("Error fetching files: {error:?}");
                                                Err((index, format!("{error:#}")))
                                            }
                                        }
                                    },
                                    Message::GotFiles,
                                ))
                            }
                        },
                    }
                } else {
                    Action::ShowError("An error occurred".to_string())
                }
            }
            Message::AddAllUrls => {
                let commands: Vec<_> = self
                    .url_input
                    .data
                    .keys()
                    .cloned()
                    .map(|index| Task::perform(async move { index }, Message::AddUrl))
                    .collect();

                Action::Run(Task::batch(commands))
            }
            Message::GotFiles(result) => match result {
                Ok((files, source_url, index)) => {
                    if let Some(input) = self.url_input.get_mut(index) {
                        input.status = UrlStatus::Loaded;
                        Action::FilesLoaded(ImportedFiles { files, source_url })
                    } else {
                        Action::ShowError("An error occurred".to_string())
                    }
                }
                Err((index, error)) => {
                    if let Some(input) = self.url_input.get_mut(index) {
                        input.status = UrlStatus::Invalid;
                    }
                    Action::ShowError(format!("Failed to load link: {error}"))
                }
            },
            Message::UrlInput((index, value)) => {
                if let Some(input) = self.url_input.get_mut(index) {
                    input.value = value;
                } else {
                    // Use IndexMap bookkeeping to avoid stale indices in `unused_indices` / `next_index`.
                    self.url_input.update(
                        index,
                        UrlInput {
                            value,
                            status: UrlStatus::None,
                        },
                    );
                }
                Action::None
            }
            Message::AddInput => {
                self.url_input.insert(UrlInput {
                    value: String::new(),
                    status: UrlStatus::None,
                });
                Action::None
            }
            Message::RemoveInput(index) => {
                self.url_input.remove(index);
                Action::None
            }
        }
    }

    pub(crate) fn view(&self) -> Element<'_, Message> {
        container(
            Column::new()
                .spacing(5)
                .push(scrollable(self.url_inputs()).height(Length::Fill))
                .push(
                    Row::new()
                        .spacing(10)
                        .push(
                            button(" Add from clipboard ")
                                .style(styles::button::primary)
                                .on_press(Message::AddUrlClipboard),
                        )
                        .push(
                            button(" + ")
                                .style(styles::button::primary)
                                .on_press(Message::AddInput),
                        )
                        .push(
                            button(" Load all ")
                                .style(styles::button::primary)
                                .on_press(Message::AddAllUrls),
                        ),
                ),
        )
        .into()
    }

    fn url_inputs(&self) -> Element<'_, Message> {
        let mut inputs = Column::new().spacing(5);

        for (index, input) in self.url_input.data.iter() {
            let mut text_input = text_input("Url", &input.value)
                .style(styles::text_input::url_input_style(input.status))
                .size(18)
                .padding(8);

            if input.status == UrlStatus::Invalid || input.status == UrlStatus::None {
                text_input = text_input
                    .on_input(|value| Message::UrlInput((*index, value)))
                    .on_submit(Message::AddUrl(*index));
            }

            let mut row = Row::new()
                .spacing(5)
                .align_y(Alignment::Center)
                .push(text_input);

            match input.status {
                UrlStatus::None | UrlStatus::Invalid => {
                    row = row.push(
                        button(
                            svg(svg::Handle::from_memory(TRASH_ICON))
                                .width(Length::Fixed(22_f32))
                                .height(Length::Fixed(22_f32))
                                .style(styles::svg::danger_svg),
                        )
                        .style(styles::button::icon)
                        .on_press(Message::RemoveInput(*index))
                        .padding(4),
                    );
                }
                UrlStatus::Loading => {
                    row = row.push(LoadingWheelWidget::new().size(30.0));
                }
                UrlStatus::Loaded => {
                    row = row.push(
                        container(
                            svg(svg::Handle::from_memory(CHECK_ICON))
                                .width(Length::Fixed(26_f32))
                                .height(Length::Fixed(26_f32))
                                .style(styles::svg::primary_svg),
                        )
                        .padding(2),
                    );
                }
            }

            inputs = inputs.push(row);
        }

        inputs.into()
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Import, Message};
    use crate::app::helpers::UrlStatus;
    use crate::config::Config;
    use crate::mega_client::mega_builder;

    #[test]
    fn links_are_checked_the_same_way_the_client_reads_them() {
        let mega = mega_builder(&Config::default()).expect("build client");
        let folder_key = "bSruKSPPubdCmm5harBJOQ";
        for (link, is_valid) in [
            (
                format!("https://mega.nz/folder/YPV0nCKS#{folder_key}"),
                true,
            ),
            (
                format!("http://mega.nz/folder/YPV0nCKS#{folder_key}/folder/8XEhXTwT"),
                true,
            ),
            (format!(" https://mega.nz/#F!YPV0nCKS!{folder_key} "), true),
            (format!("https://mega.nz/file/YPV0nCKS#{folder_key}"), false),
            (
                format!("see https://mega.nz/folder/YPV0nCKS#{folder_key}"),
                false,
            ),
            (String::new(), false),
        ] {
            let mut import = Import::new();
            import.update(Message::UrlInput((0, link.clone())), &mega);
            let action = import.update(Message::AddUrl(0), &mega);
            let status = import.url_input.get_mut(0).expect("input").status;

            assert_eq!(matches!(action, Action::Run(_)), is_valid, "{link:?}");
            assert_eq!(status == UrlStatus::Loading, is_valid, "{link:?}");
            assert_eq!(status == UrlStatus::Invalid, !is_valid, "{link:?}");
        }
    }

    #[test]
    fn a_link_that_fails_to_load_shows_the_reason() {
        let mega = mega_builder(&Config::default()).expect("build client");
        let mut import = Import::new();
        let reason = "the shared folder has no item with ID 8XEhXTwT".to_string();

        let action = import.update(Message::GotFiles(Err((0, reason.clone()))), &mega);

        let Action::ShowError(error) = action else {
            panic!("the reason must be shown");
        };
        assert!(error.ends_with(&reason), "{error}");
        let status = import.url_input.get_mut(0).expect("input").status;
        assert!(status == UrlStatus::Invalid);
    }
}
