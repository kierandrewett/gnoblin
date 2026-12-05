//! A `wp_color_manager_v1` client: every event its objects hear is noted, one line each, in [`App::colour_log`]
//! (`crates/protocols/wp-color-management-v1/tests/color_management.rs`).

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1, wp_color_management_surface_feedback_v1, wp_color_management_surface_v1,
    wp_color_manager_v1, wp_image_description_creator_icc_v1, wp_image_description_creator_params_v1,
    wp_image_description_info_v1, wp_image_description_v1,
};

use super::App;

/// An enum value as the log line names it: the variant's debug name, or the raw number of one the client does not know.
fn named<T: std::fmt::Debug>(value: WEnum<T>) -> String {
    match value {
        WEnum::Value(value) => format!("{value:?}"),
        WEnum::Unknown(raw) => format!("unknown({raw})"),
    }
}

impl Dispatch<wp_color_manager_v1::WpColorManagerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_color_manager_v1::WpColorManagerV1,
        event: wp_color_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_color_manager_v1::Event;
        let line = match event {
            Event::SupportedIntent { render_intent } => format!("intent {}", named(render_intent)),
            Event::SupportedFeature { feature } => format!("feature {}", named(feature)),
            Event::SupportedTfNamed { tf } => format!("tf {}", named(tf)),
            Event::SupportedPrimariesNamed { primaries } => format!("primaries {}", named(primaries)),
            Event::Done => "done".to_owned(),
            _ => "manager other".to_owned(),
        };
        state.colour_log.push(line);
    }
}

impl Dispatch<wp_color_management_output_v1::WpColorManagementOutputV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_color_management_output_v1::WpColorManagementOutputV1,
        event: wp_color_management_output_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_color_management_output_v1::Event::ImageDescriptionChanged = event {
            state.colour_log.push("output changed".to_owned());
        }
    }
}

impl Dispatch<wp_color_management_surface_v1::WpColorManagementSurfaceV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &wp_color_management_surface_v1::WpColorManagementSurfaceV1,
        _: wp_color_management_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1,
        event: wp_color_management_surface_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_color_management_surface_feedback_v1::Event::PreferredChanged { identity } = event {
            state.colour_log.push(format!("preferred changed {identity}"));
        }
    }
}

impl Dispatch<wp_image_description_creator_icc_v1::WpImageDescriptionCreatorIccV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &wp_image_description_creator_icc_v1::WpImageDescriptionCreatorIccV1,
        _: wp_image_description_creator_icc_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1,
        _: wp_image_description_creator_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_image_description_v1::WpImageDescriptionV1, ()> for App {
    fn event(
        state: &mut Self,
        description: &wp_image_description_v1::WpImageDescriptionV1,
        event: wp_image_description_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = description.id().protocol_id();
        let line = match event {
            wp_image_description_v1::Event::Ready { identity } => format!("description {id} ready {identity}"),
            wp_image_description_v1::Event::Failed { cause, msg } => {
                format!("description {id} failed {} {msg}", named(cause))
            }
            _ => format!("description {id} other"),
        };
        state.colour_log.push(line);
    }
}

impl Dispatch<wp_image_description_info_v1::WpImageDescriptionInfoV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_image_description_info_v1::WpImageDescriptionInfoV1,
        event: wp_image_description_info_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_image_description_info_v1::Event;
        let line = match event {
            Event::TfNamed { tf } => format!("info tf {}", named(tf)),
            Event::PrimariesNamed { primaries } => format!("info primaries {}", named(primaries)),
            Event::Luminances {
                min_lum,
                max_lum,
                reference_lum,
            } => format!("info luminances {min_lum} {max_lum} {reference_lum}"),
            Event::TargetLuminance { min_lum, max_lum } => format!("info target luminance {min_lum} {max_lum}"),
            Event::Done => "info done".to_owned(),
            _ => return,
        };
        state.colour_log.push(line);
    }
}
