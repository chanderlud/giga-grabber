use crate::app::helpers::Route;
use crate::app::screens::{CHOOSE_ICON, HOME_ICON, IMPORT_ICON, SELECTED_ICON, SETTINGS_ICON};
use crate::app::styles;
use iced::widget::{Column, Row, button, container, space, svg, text};
use iced::{Alignment, Element, Length, Theme};

pub(crate) fn sidebar(
    current_route: &Route,
    choose_files_disabled: bool,
) -> Element<'static, Route> {
    container(
        Column::new()
            .padding(4)
            .spacing(4)
            .push(nav_button("Home", Route::Home, current_route, false))
            .push(nav_button("Import", Route::Import, current_route, false))
            .push(nav_button(
                "Choose files",
                Route::ChooseFiles,
                current_route,
                choose_files_disabled,
            ))
            .push(space::vertical().height(Length::Fill))
            .push(nav_button(
                "Settings",
                Route::Settings,
                current_route,
                false,
            )),
    )
    .width(Length::Fixed(170_f32))
    .height(Length::Fill)
    .style(background)
    .into()
}

/// The same destinations as the sidebar, in a row for narrow screens.
pub(crate) fn bottom_bar(
    current_route: &Route,
    choose_files_disabled: bool,
) -> Element<'static, Route> {
    container(
        Row::new()
            .padding(4)
            .spacing(4)
            .push(bar_button("Home", Route::Home, current_route, false))
            .push(bar_button("Import", Route::Import, current_route, false))
            .push(bar_button(
                "Files",
                Route::ChooseFiles,
                current_route,
                choose_files_disabled,
            ))
            .push(bar_button(
                "Settings",
                Route::Settings,
                current_route,
                false,
            )),
    )
    .width(Length::Fill)
    .style(background)
    .into()
}

fn bar_button<'a>(
    label: &'a str,
    route: Route,
    current_route: &Route,
    disabled: bool,
) -> Element<'a, Route> {
    let active = current_route == &route;
    button(
        Column::new()
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .push(nav_icon(&route, active, disabled))
            .push(text(label).size(13)),
    )
    .style(styles::button::navigation(active))
    .width(Length::FillPortion(1))
    .padding(4)
    .on_press_maybe((!disabled).then_some(route))
    .into()
}

fn background(theme: &Theme) -> container::Style {
    let palette = theme.extended_palette();
    let is_vanilla = styles::is_vanilla(theme);
    container::Style {
        background: Some(
            if is_vanilla {
                palette.background.weak.color
            } else {
                palette.background.strong.color
            }
            .into(),
        ),
        ..Default::default()
    }
}

fn nav_button<'a>(
    label: &'a str,
    route: Route,
    current_route: &Route,
    disabled: bool,
) -> Element<'a, Route> {
    let mut row = Row::new()
        .align_y(Alignment::Center)
        .height(Length::Fixed(40_f32));

    if current_route == &route {
        let style = styles::svg::nav_svg(disabled);
        row = row
            .push(
                svg(svg::Handle::from_memory(SELECTED_ICON))
                    .style(style)
                    .width(Length::Fixed(4_f32))
                    .height(Length::Fixed(25_f32)),
            )
            .push(space::horizontal().width(Length::Fixed(8_f32)))
    } else {
        row = row.push(space::horizontal().width(Length::Fixed(12_f32)))
    }

    row = row
        .push(nav_icon(&route, current_route == &route, disabled))
        .push(space::horizontal().width(Length::Fixed(12_f32)));

    let mut b = button(row.push(text(label)))
        .style(styles::button::navigation(current_route == &route))
        .width(Length::Fill)
        .padding(0);

    if !disabled {
        b = b.on_press(route);
    }

    b.into()
}

fn nav_icon(route: &Route, active: bool, disabled: bool) -> Element<'static, Route> {
    let handle = match route {
        Route::Home => svg::Handle::from_memory(HOME_ICON),
        Route::Import => svg::Handle::from_memory(IMPORT_ICON),
        Route::ChooseFiles => svg::Handle::from_memory(CHOOSE_ICON),
        Route::Settings => svg::Handle::from_memory(SETTINGS_ICON),
    };

    container(
        svg(handle)
            .width(Length::Fixed(28_f32))
            .height(Length::Fixed(28_f32))
            .style(styles::svg::nav_svg(disabled)),
    )
    .padding(4)
    .style(styles::container::icon_style(active))
    .into()
}
