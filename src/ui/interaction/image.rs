use slint::ComponentHandle;

use crate::ui::{ClipboardWindow, ImageView, ImageViewport, Interaction};

struct Zoom {
    wheel_step: f32,
    step_factor: f32,
    max_steps: f32,
    out_limit: f32,
    in_limit: f32,
}

pub(super) fn connect(window: &ClipboardWindow) {
    let zoom = Zoom {
        wheel_step: window.get_zoom_wheel_step(),
        step_factor: window.get_zoom_step_factor(),
        max_steps: window.get_zoom_max_steps() as f32,
        out_limit: window.get_zoom_out_limit(),
        in_limit: window.get_zoom_in_limit(),
    };
    let interaction = window.global::<Interaction>();
    interaction.on_pan_image(pan);
    interaction
        .on_zoom_image(move |view, viewport, delta, x, y| zoom.apply(view, viewport, delta, x, y));
}

fn visible_scale(view: &ImageView, viewport: &ImageViewport) -> f32 {
    if view.scale == 0.0 {
        viewport.fit_scale
    } else {
        view.scale
    }
}

fn pan(mut view: ImageView, viewport: ImageViewport, dx: f32, dy: f32) -> ImageView {
    let scale = visible_scale(&view, &viewport);
    view.x = (view.x + dx).clamp(
        (viewport.width - viewport.image_width * scale).min(0.0),
        0.0,
    );
    view.y = (view.y + dy).clamp(
        (viewport.height - viewport.image_height * scale).min(0.0),
        0.0,
    );
    view
}

impl Zoom {
    fn apply(
        &self,
        view: ImageView,
        viewport: ImageViewport,
        delta: f32,
        x: f32,
        y: f32,
    ) -> ImageView {
        let current = visible_scale(&view, &viewport);
        if delta == 0.0
            || current <= 0.0
            || viewport.image_width <= 0.0
            || viewport.image_height <= 0.0
        {
            return view;
        }

        let steps = (delta / self.wheel_step).clamp(-self.max_steps, self.max_steps);
        let next = (current * self.step_factor.powf(steps)).clamp(
            viewport.fit_scale.min(1.0) / self.out_limit,
            viewport.fit_scale.max(1.0) * self.in_limit,
        );
        if next == current {
            return view;
        }

        let target_x = zoom_offset(
            x,
            view.x,
            viewport.width,
            viewport.image_width,
            current,
            next,
        );
        let target_y = zoom_offset(
            y,
            view.y,
            viewport.height,
            viewport.image_height,
            current,
            next,
        );
        pan(
            ImageView {
                scale: next,
                ..Default::default()
            },
            viewport,
            target_x,
            target_y,
        )
    }
}

fn zoom_offset(
    pointer: f32,
    offset: f32,
    viewport: f32,
    image: f32,
    current: f32,
    next: f32,
) -> f32 {
    let current_size = image * current;
    let current_center = ((viewport - current_size) / 2.0).max(0.0);
    let anchor = ((pointer - current_center - offset) / current_size).clamp(0.0, 1.0);
    let next_size = image * next;
    let next_center = ((viewport - next_size) / 2.0).max(0.0);
    pointer - next_center - anchor * next_size
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_preserves_the_pointer_anchor_and_pan_stays_inside_the_image() {
        let zoom = Zoom {
            wheel_step: 40.0,
            step_factor: 2.0,
            max_steps: 3.0,
            out_limit: 4.0,
            in_limit: 8.0,
        };
        let viewport = ImageViewport {
            width: 100.0,
            height: 100.0,
            image_width: 200.0,
            image_height: 200.0,
            fit_scale: 0.5,
        };
        let view = zoom.apply(ImageView::default(), viewport.clone(), 40.0, 25.0, 70.0);
        assert_eq!((view.scale, view.x, view.y), (1.0, -25.0, -70.0));

        let view = pan(view, viewport, -200.0, 200.0);
        assert_eq!((view.x, view.y), (-100.0, 0.0));
    }
}
