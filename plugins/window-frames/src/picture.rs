//! Rendering a titlebar part with iced (its tiny-skia renderer, on the CPU) into a `buffer` node's pixels.
//!
//! Gnoblin draws nothing: this plugin builds its parts as iced widgets, renders them here and hands the compositor the picture.

use gnoblin::host::{Node, Pixels};
use iced_core::alignment::Vertical;
use iced_core::renderer::{Headless as _, Style};
use iced_core::text::{Alignment, LineHeight, Paragraph as _, Shaping, Text, Wrapping};
use iced_core::{Color, Element, Font, Size, Theme, mouse};
use iced_renderer::Renderer;
use iced_runtime::user_interface::{Cache, UserInterface};

/// The paragraph type of the plugin's renderer: what lays a text out.
type Paragraph = <Renderer as iced_core::text::Renderer>::Paragraph;

/// The iced renderer of this plugin, made once and used for every part.
pub(crate) struct Painter {
    renderer: Renderer,
}

impl Painter {
    pub(crate) fn new() -> Painter {
        Painter {
            renderer: Renderer::new(Font::DEFAULT, iced_core::Pixels(13.0)),
        }
    }

    /// How wide `content` is on one line at `size` logical pixels, laid out as a `text` widget with `shaping` and no wrapping
    /// lays it out: the width its picture needs to show all of it.
    pub(crate) fn text_width(&self, content: &str, size: f32, shaping: Shaping) -> f64 {
        let paragraph = Paragraph::with_text(Text {
            content,
            bounds: Size::INFINITE,
            size: iced_core::Pixels(size),
            line_height: LineHeight::default(),
            font: Font::DEFAULT,
            align_x: Alignment::Default,
            align_y: Vertical::Top,
            shaping,
            wrapping: Wrapping::None,
        });
        f64::from(paragraph.min_width())
    }

    /// Renders `view` over `width` x `height` logical pixels at `scale` and writes the picture to `node`.
    ///
    /// # Errors
    ///
    /// The tree refuses the picture (the node is gone, or the size is out of range).
    pub(crate) fn paint<M>(
        &mut self,
        node: &Node,
        view: Element<'_, M, Theme, Renderer>,
        width: f64,
        height: f64,
        scale: f64,
    ) -> gnoblin::Result<()> {
        let size = Size::new(width as f32, height as f32);
        let mut ui = UserInterface::build(view, size, Cache::default(), &mut self.renderer);
        ui.draw(
            &mut self.renderer,
            &Theme::Dark,
            &Style {
                text_color: Color::WHITE,
            },
            mouse::Cursor::Unavailable,
        );
        // The widget state owns the laid-out text and the renderer holds it only weakly, so it must outlive the screenshot:
        // dropped before it, every label would be left out of the picture.
        let cache = ui.into_cache();
        let side = |logical: f64| ((logical * scale).ceil() as u32).max(1);
        let (pixel_width, pixel_height) = (side(width), side(height));
        let rows = self
            .renderer
            .screenshot(Size::new(pixel_width, pixel_height), scale as f32, Color::TRANSPARENT);
        drop(cache);
        node.set_pixels(&Pixels {
            width: pixel_width,
            height: pixel_height,
            rows: &rows,
            damage: &[],
        })?;
        Ok(())
    }
}
