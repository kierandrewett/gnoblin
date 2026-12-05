//! `wp_color_manager_v1` against real clients.
//!
//! The scenarios are the failure modes listed at the top of `crates/protocols/wp-color-management-v1/src/lib.rs`, plus
//! what a client is told: what the manager advertises, what an SDR output and a surface's preferred description are,
//! and that equal descriptions share an identity. An HDR output's description is `glue/wp_color_management_v1.rs` in
//! `gnoblin-wayland` (the headless backend drives no output in HDR).

use gnoblin_wayland_testkit::session;

use session::{App, Client, Session};
use wayland_client::Proxy;
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1::WpColorManagementOutputV1,
    wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1,
    wp_color_management_surface_v1::{self, WpColorManagementSurfaceV1},
    wp_color_manager_v1::{self, Primaries, RenderIntent, TransferFunction, WpColorManagerV1},
    wp_image_description_creator_params_v1::{self, WpImageDescriptionCreatorParamsV1},
    wp_image_description_info_v1::WpImageDescriptionInfoV1,
    wp_image_description_v1::{self, WpImageDescriptionV1},
};

/// Binds the manager and waits for its first `done`.
fn manager(client: &mut Client) -> WpColorManagerV1 {
    let manager: WpColorManagerV1 = client
        .globals
        .bind(&client.qh, 1..=1, ())
        .expect("the session advertises wp_color_manager_v1");
    client.wait_until("the manager's done", |app| {
        app.colour_log.iter().any(|line| line == "done")
    });
    manager
}

/// A parameter set with a named transfer function and named primaries.
fn named(
    client: &Client,
    manager: &WpColorManagerV1,
    tf: TransferFunction,
    primaries: Primaries,
) -> WpImageDescriptionCreatorParamsV1 {
    let params = manager.create_parametric_creator(&client.qh, ());
    params.set_tf_named(tf);
    params.set_primaries_named(primaries);
    params
}

/// The `ready` identity `description` was sent, waiting for it.
fn ready(client: &mut Client, description: &WpImageDescriptionV1) -> u32 {
    let prefix = format!("description {} ready ", description.id().protocol_id());
    client.wait_until("the description's ready", |app| {
        app.colour_log.iter().any(|line| line.starts_with(&prefix))
    });
    client
        .state
        .colour_log
        .iter()
        .find_map(|line| line.strip_prefix(&prefix))
        .and_then(|identity| identity.parse().ok())
        .expect("a ready line names its identity")
}

/// Asks `description` for its information and returns the lines it sent, `done` included.
fn information(client: &mut Client, description: &WpImageDescriptionV1) -> Vec<String> {
    let start = client.state.colour_log.len();
    let _info: WpImageDescriptionInfoV1 = description.get_information(&client.qh, ());
    client.wait_until("the information's done", |app: &App| {
        app.colour_log[start..].iter().any(|line| line == "info done")
    });
    client.state.colour_log[start..].to_vec()
}

#[test]
fn the_manager_advertises_perceptual_parametric_and_its_names() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let _manager = manager(&mut client);
        let log = &client.state.colour_log;
        let expected = [
            "intent Perceptual",
            "feature Parametric",
            "feature SetPrimaries",
            "feature SetLuminances",
            "feature SetMasteringDisplayPrimaries",
            "tf Srgb",
            "tf ExtSrgb",
            "tf Gamma22",
            "tf Bt1886",
            "tf ExtLinear",
            "tf St2084Pq",
            "tf Hlg",
            "primaries Srgb",
            "primaries Bt2020",
            "primaries DisplayP3",
            "primaries DciP3",
            "primaries AdobeRgb",
        ];
        for line in expected {
            assert!(log.iter().any(|seen| seen == line), "{line} advertised in {log:?}");
        }
        assert_eq!(
            log.iter().filter(|line| line.starts_with("intent ")).count(),
            1,
            "{log:?}"
        );
        assert_eq!(
            log.iter().filter(|line| line.starts_with("feature ")).count(),
            4,
            "{log:?}"
        );
        assert_eq!(log.iter().filter(|line| line.starts_with("tf ")).count(), 7, "{log:?}");
        assert_eq!(
            log.iter().filter(|line| line.starts_with("primaries ")).count(),
            5,
            "{log:?}"
        );
        assert_eq!(log.last().map(String::as_str), Some("done"));
    });
}

#[test]
fn an_sdr_output_and_its_surfaces_prefer_srgb() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let output: WpColorManagementOutputV1 = manager.get_output(&client.output, &client.qh, ());
        let description = output.get_image_description(&client.qh, ());
        let output_identity = ready(&mut client, &description);
        let info = information(&mut client, &description);
        assert!(info.iter().any(|line| line == "info tf Srgb"), "{info:?}");
        assert!(info.iter().any(|line| line == "info primaries Srgb"), "{info:?}");
        assert!(info.iter().any(|line| line == "info luminances 2000 80 80"), "{info:?}");

        let surface = client.compositor.create_surface(&client.qh, ());
        let feedback: WpColorManagementSurfaceFeedbackV1 = manager.get_surface_feedback(&surface, &client.qh, ());
        let preferred = feedback.get_preferred(&client.qh, ());
        assert_eq!(
            ready(&mut client, &preferred),
            output_identity,
            "the same description, the same identity"
        );
        let info = information(&mut client, &preferred);
        assert!(info.iter().any(|line| line == "info tf Srgb"), "{info:?}");
    });
}

#[test]
fn a_described_surface_commits_and_equal_descriptions_share_an_identity() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let first = named(&client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020).create(&client.qh, ());
        let second = named(&client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020).create(&client.qh, ());
        let other = named(&client, &manager, TransferFunction::Hlg, Primaries::Bt2020).create(&client.qh, ());
        let first_identity = ready(&mut client, &first);
        assert_eq!(ready(&mut client, &second), first_identity);
        assert_ne!(ready(&mut client, &other), first_identity);

        let window = client.map_solid_window("colour.test", "described", (64, 48), [0x40, 0x80, 0xc0, 0xff]);
        let colour: WpColorManagementSurfaceV1 = manager.get_surface(&window.surface, &client.qh, ());
        colour.set_image_description(&first, RenderIntent::Perceptual);
        window.surface.commit();
        colour.unset_image_description();
        window.surface.commit();
        client.roundtrip();
        client.roundtrip();
    });
}

#[test]
fn a_second_object_for_one_surface_is_refused_and_a_released_surface_takes_a_new_one() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let surface = client.compositor.create_surface(&client.qh, ());
        let first: WpColorManagementSurfaceV1 = manager.get_surface(&surface, &client.qh, ());
        first.destroy();
        let _again: WpColorManagementSurfaceV1 = manager.get_surface(&surface, &client.qh, ());
        client.roundtrip();
        let _second: WpColorManagementSurfaceV1 = manager.get_surface(&surface, &client.qh, ());
        assert_eq!(
            client.protocol_error(),
            (
                "wp_color_manager_v1".to_owned(),
                wp_color_manager_v1::Error::SurfaceExists as u32
            )
        );
    });
}

#[test]
fn an_icc_creator_is_an_unsupported_feature() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let _icc = manager.create_icc_creator(&client.qh, ());
        assert_eq!(
            client.protocol_error(),
            (
                "wp_color_manager_v1".to_owned(),
                wp_color_manager_v1::Error::UnsupportedFeature as u32
            )
        );
    });
}

#[test]
fn a_power_transfer_function_is_an_unsupported_feature() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let params = manager.create_parametric_creator(&client.qh, ());
        params.set_tf_power(2_400_000);
        assert_eq!(
            client.protocol_error(),
            (
                "wp_image_description_creator_params_v1".to_owned(),
                wp_image_description_creator_params_v1::Error::UnsupportedFeature as u32
            )
        );
    });
}

/// Runs `misuse` on a fresh parameter set and expects `error` on it.
fn refused(misuse: fn(&Client, &WpColorManagerV1), error: wp_image_description_creator_params_v1::Error) {
    Session::start().run(move |session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        misuse(&client, &manager);
        assert_eq!(
            client.protocol_error(),
            ("wp_image_description_creator_params_v1".to_owned(), error as u32)
        );
    });
}

#[test]
fn create_without_primaries_is_an_incomplete_set() {
    refused(
        |client, manager| {
            let params = manager.create_parametric_creator(&client.qh, ());
            params.set_tf_named(TransferFunction::Srgb);
            let _description = params.create(&client.qh, ());
        },
        wp_image_description_creator_params_v1::Error::IncompleteSet,
    );
}

#[test]
fn a_transfer_function_set_twice_is_already_set() {
    refused(
        |client, manager| {
            let params = named(client, manager, TransferFunction::Srgb, Primaries::Srgb);
            params.set_tf_named(TransferFunction::Gamma22);
        },
        wp_image_description_creator_params_v1::Error::AlreadySet,
    );
}

#[test]
fn an_unadvertised_transfer_function_is_invalid() {
    refused(
        |client, manager| {
            let params = manager.create_parametric_creator(&client.qh, ());
            params.set_tf_named(TransferFunction::Gamma28);
        },
        wp_image_description_creator_params_v1::Error::InvalidTf,
    );
}

#[test]
fn unadvertised_primaries_are_invalid() {
    refused(
        |client, manager| {
            let params = manager.create_parametric_creator(&client.qh, ());
            params.set_primaries_named(Primaries::Ntsc);
        },
        wp_image_description_creator_params_v1::Error::InvalidPrimariesNamed,
    );
}

#[test]
fn a_reference_white_at_the_minimum_is_an_invalid_luminance() {
    refused(
        |client, manager| {
            let params = manager.create_parametric_creator(&client.qh, ());
            params.set_luminances(10_000, 100, 1);
        },
        wp_image_description_creator_params_v1::Error::InvalidLuminance,
    );
}

#[test]
fn a_max_cll_above_the_mastering_range_is_an_invalid_luminance() {
    refused(
        |client, manager| {
            let params = named(client, manager, TransferFunction::St2084Pq, Primaries::Bt2020);
            params.set_mastering_luminance(1, 1000);
            params.set_max_cll(2000);
            let _description = params.create(&client.qh, ());
        },
        wp_image_description_creator_params_v1::Error::InvalidLuminance,
    );
}

#[test]
fn an_intent_that_was_not_advertised_is_refused_on_the_surface() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let surface = client.compositor.create_surface(&client.qh, ());
        let colour: WpColorManagementSurfaceV1 = manager.get_surface(&surface, &client.qh, ());
        let params = manager.create_parametric_creator(&client.qh, ());
        params.set_tf_named(TransferFunction::Srgb);
        params.set_primaries_named(Primaries::Srgb);
        let description = params.create(&client.qh, ());
        let _ = ready(&mut client, &description);
        colour.set_image_description(&description, RenderIntent::Relative);
        assert_eq!(
            client.protocol_error(),
            (
                "wp_color_management_surface_v1".to_owned(),
                wp_color_management_surface_v1::Error::RenderIntent as u32
            )
        );
    });
}

#[test]
fn a_request_on_a_surface_object_whose_surface_is_gone_is_inert() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let surface = client.compositor.create_surface(&client.qh, ());
        let colour: WpColorManagementSurfaceV1 = manager.get_surface(&surface, &client.qh, ());
        surface.destroy();
        colour.unset_image_description();
        assert_eq!(
            client.protocol_error(),
            (
                "wp_color_management_surface_v1".to_owned(),
                wp_color_management_surface_v1::Error::Inert as u32
            )
        );
    });
}

#[test]
fn a_clients_own_description_has_no_information() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.socket());
        let manager = manager(&mut client);
        let description = named(&client, &manager, TransferFunction::Srgb, Primaries::Srgb).create(&client.qh, ());
        let _ = ready(&mut client, &description);
        let _info: WpImageDescriptionInfoV1 = description.get_information(&client.qh, ());
        assert_eq!(
            client.protocol_error(),
            (
                "wp_image_description_v1".to_owned(),
                wp_image_description_v1::Error::NoInformation as u32
            )
        );
    });
}
