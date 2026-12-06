//! An output's frame timing on its screen node: the period's figures (`frame_draw_ms` and the other `frame_*` numbers)
//! and, while the plugin asks for them with `frame_events`, each presented frame (`frame_sequence`, `frame_last_*`).
//!
//! A move out of `compose.rs` like `seat_input.rs`. The compositor measures the frames (`gnoblin-wayland`'s
//! `frame_timing.rs` and `frame_stats.rs`); what lives here is the tree's part: the values written on the screen node,
//! which the tree announces only when they differ from the node's.

use super::*;

/// One output's frame timing over one period, as the screen node publishes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameSummary {
    /// The mean draw time of the period's frames, in milliseconds.
    pub draw_ms: f64,
    /// The longest draw time of the period, in milliseconds.
    pub draw_max_ms: f64,
    /// The mean time between two presentations drawn back to back in the period, in milliseconds; 0 when it had none.
    pub interval_ms: f64,
    /// The longest of those, in milliseconds.
    pub interval_max_ms: f64,
    /// The frames that missed a refresh since the output appeared.
    pub missed_total: u64,
    /// The frames the output presented since it appeared.
    pub presented_total: u64,
}

/// One presented frame, as the screen node reports it while `frame_events` is true.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameReport {
    /// The frames the output presented since it appeared, this one included.
    pub sequence: u64,
    /// The frame's draw time, in milliseconds.
    pub draw_ms: f64,
    /// The time since the frame before, in milliseconds; 0 for the first.
    pub interval_ms: f64,
    /// Whether the frame missed a refresh.
    pub missed: bool,
    /// When the frame reached the screen, in milliseconds of `CLOCK_MONOTONIC`.
    pub presented_ms: f64,
}

impl Composer {
    /// Whether the plugin asked to hear each frame `output` presents: its screen node's `frame_events`, while the plugin
    /// host holds the tree.
    #[must_use]
    pub fn frame_events_wanted(&self, output: OutputId) -> bool {
        if !self.scene.holder_attached() {
            return false;
        }
        let Some(node) = self.screens.get(&output).copied() else {
            return false;
        };
        matches!(
            self.scene.value(node, member::screen::FRAME_EVENTS),
            Some(TreeValue::Bool(true))
        )
    }

    /// Writes a period's frame timing on `output`'s screen node.
    pub fn set_output_frame_summary(&mut self, output: OutputId, summary: &FrameSummary) {
        let Some(node) = self.screens.get(&output).copied() else {
            return;
        };
        let values = [
            (member::screen::FRAME_DRAW_MS, summary.draw_ms),
            (member::screen::FRAME_DRAW_MAX_MS, summary.draw_max_ms),
            (member::screen::FRAME_INTERVAL_MS, summary.interval_ms),
            (member::screen::FRAME_INTERVAL_MAX_MS, summary.interval_max_ms),
            // Counts are published as doubles like every other number on the tree; one below 2^53 is exact.
            (member::screen::FRAME_MISSED_TOTAL, summary.missed_total as f64),
            (member::screen::FRAME_PRESENTED_TOTAL, summary.presented_total as f64),
        ];
        for (key, value) in values {
            self.write(node, key, TreeValue::Double(value));
        }
    }

    /// Writes one presented frame of `output` on its screen node, for a plugin that asked with `frame_events`.
    pub fn report_output_frame(&mut self, output: OutputId, report: &FrameReport) {
        let Some(node) = self.screens.get(&output).copied() else {
            return;
        };
        self.write(
            node,
            member::screen::FRAME_LAST_DRAW_MS,
            TreeValue::Double(report.draw_ms),
        );
        self.write(
            node,
            member::screen::FRAME_LAST_INTERVAL_MS,
            TreeValue::Double(report.interval_ms),
        );
        self.write(node, member::screen::FRAME_LAST_MISSED, TreeValue::Bool(report.missed));
        self.write(
            node,
            member::screen::FRAME_LAST_PRESENTED_MS,
            TreeValue::Double(report.presented_ms),
        );
        // Written last: a reader that sees the sequence change finds the frame's values beside it in the same batch.
        self.write(
            node,
            member::screen::FRAME_SEQUENCE,
            TreeValue::Double(report.sequence as f64),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_composer() -> (Composer, OutputId, NodeId) {
        let mut composer = Composer::new();
        let output = OutputId::new(0);
        composer.set_output(output, Rect::new(0, 0, 800, 600));
        let node = composer.screens[&output];
        (composer, output, node)
    }

    #[test]
    fn a_summary_and_a_report_are_written_on_the_screen_node() {
        let (mut composer, output, node) = screen_composer();
        let summary = FrameSummary {
            draw_ms: 2.5,
            draw_max_ms: 4.0,
            interval_ms: 16.6,
            interval_max_ms: 33.3,
            missed_total: 3,
            presented_total: 120,
        };
        composer.set_output_frame_summary(output, &summary);
        let read = |composer: &Composer, key: &str| composer.scene.value(node, key).cloned();
        assert_eq!(
            read(&composer, member::screen::FRAME_DRAW_MS),
            Some(TreeValue::Double(2.5))
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_INTERVAL_MAX_MS),
            Some(TreeValue::Double(33.3))
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_MISSED_TOTAL),
            Some(TreeValue::Double(3.0))
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_PRESENTED_TOTAL),
            Some(TreeValue::Double(120.0))
        );

        composer.report_output_frame(
            output,
            &FrameReport {
                sequence: 121,
                draw_ms: 1.5,
                interval_ms: 16.0,
                missed: true,
                presented_ms: 9_000.0,
            },
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_SEQUENCE),
            Some(TreeValue::Double(121.0))
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_LAST_MISSED),
            Some(TreeValue::Bool(true))
        );
        assert_eq!(
            read(&composer, member::screen::FRAME_LAST_PRESENTED_MS),
            Some(TreeValue::Double(9_000.0))
        );
    }

    #[test]
    fn frame_events_are_wanted_only_while_the_plugin_host_holds_the_tree_and_asked_for_them() {
        let (mut composer, output, node) = screen_composer();
        assert!(!composer.frame_events_wanted(output), "nobody asked");
        composer.with_scene(|scene| {
            scene
                .set_value(node, member::screen::FRAME_EVENTS, TreeValue::Bool(true))
                .expect("the node takes it");
        });
        assert!(!composer.frame_events_wanted(output), "no plugin host holds the tree");
        composer.with_scene(|scene| scene.set_holder_attached(true));
        assert!(composer.frame_events_wanted(output));
        assert!(
            !composer.frame_events_wanted(OutputId::new(7)),
            "an output with no screen node"
        );
    }
}
