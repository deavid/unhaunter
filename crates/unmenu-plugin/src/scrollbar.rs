use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::ui::{ComputedNode, ScrollPosition, UiGlobalTransform};
use unmenu_core::colors;
use unmenu_core::components::MenuItemInteractive;
use unmenu_core::events::KeyboardNavigate;
use unmenu_core::scrollbar::{
    ScrollableListContainer, ScrollbarContainer, ScrollbarDownArrow, ScrollbarThumb,
    ScrollbarTrack, ScrollbarUpArrow,
};

const DEFAULT_THUMB_HEIGHT_PX: f32 = 48.0;
const LINE_HEIGHT_PX: f32 = 21.0;
const ARROW_STEP_PX: f32 = 60.0;
const ITEM_GAP_PX: f32 = 2.0;

/// Returns a safe inverse scale factor (`1.0` if unset/non-positive in headless tests).
fn safe_inv_scale(node: &ComputedNode) -> f32 {
    if node.inverse_scale_factor > 0.0 {
        node.inverse_scale_factor
    } else {
        1.0
    }
}

/// Logical height (`size().y * inverse_scale_factor`) of a `ComputedNode`.
fn logical_height(node: &ComputedNode) -> f32 {
    node.size().y * safe_inv_scale(node)
}

/// Computes `(content_height, max_scroll)` in **logical** pixels for a `ScrollableListContainer`.
///
/// Prefers Bevy's layout-computed `content_size().y` (which already includes margins, padding,
/// gaps, and spacer nodes) and falls back to summing direct child heights in headless tests that
/// do not run `ui_layout_system`.
fn compute_content_and_max_scroll(
    container_node: &ComputedNode,
    children: &Children,
    item_node_query: &Query<&ComputedNode, Without<ScrollableListContainer>>,
) -> (f32, f32) {
    let inv = safe_inv_scale(container_node);
    let container_height = container_node.size().y * inv;
    let content_height = if container_node.content_size().y > 0.0 {
        container_node.content_size().y * inv
    } else {
        let mut sum = 0.0;
        for child_entity in children.iter() {
            if let Ok(child_node) = item_node_query.get(child_entity) {
                sum += logical_height(child_node) + ITEM_GAP_PX;
            }
        }
        sum
    };
    let max_scroll = (content_height - container_height).max(0.0);
    (content_height, max_scroll)
}

/// Ensures that the keyboard-selected item remains visible in the scrollable list by adjusting scroll position.
pub(crate) fn ensure_selected_item_visible(
    mut keyboard_nav_events: MessageReader<KeyboardNavigate>,
    mut container_query: Query<
        (Entity, &Node, &ComputedNode, &Children, &mut ScrollPosition),
        With<ScrollableListContainer>,
    >,
    item_node_query: Query<&ComputedNode, Without<ScrollableListContainer>>,
    items_query: Query<(&ComputedNode, &MenuItemInteractive)>,
) {
    if keyboard_nav_events.is_empty() {
        return;
    }

    const SCROLL_MARGIN_PX: f32 = 80.0;

    if let Ok((_entity, _node, container_computed, children, mut scroll_position)) =
        container_query.single_mut()
    {
        let container_height = logical_height(container_computed);
        let (_content_height, max_scroll) =
            compute_content_and_max_scroll(container_computed, children, &item_node_query);
        let current_scroll_y = scroll_position.y;

        let mut sorted_items_data: Vec<_> = items_query
            .iter()
            .map(|(computed, item)| (item.identifier, logical_height(computed)))
            .collect();
        sorted_items_data.sort_by_key(|(id, _)| *id);

        for ev in keyboard_nav_events.read() {
            let selected_idx = ev.0;

            let mut current_y_offset = 0.0;
            let mut selected_item_top_y = 0.0;
            let mut selected_item_height = 0.0;
            let mut found = false;

            for (id, height) in sorted_items_data.iter() {
                if *id == selected_idx {
                    selected_item_top_y = current_y_offset;
                    selected_item_height = *height;
                    found = true;
                    break;
                }
                current_y_offset += height + ITEM_GAP_PX;
            }

            if !found {
                warn!("Selected item {} not found!", selected_idx);
                continue;
            }

            let item_bottom_in_content = selected_item_top_y + selected_item_height;
            let visible_top_with_margin = current_scroll_y + SCROLL_MARGIN_PX;
            let visible_bottom_with_margin = current_scroll_y + container_height - SCROLL_MARGIN_PX;

            let mut new_scroll_y = current_scroll_y;

            if selected_item_top_y < visible_top_with_margin {
                new_scroll_y = selected_item_top_y - SCROLL_MARGIN_PX;
            } else if item_bottom_in_content > visible_bottom_with_margin {
                new_scroll_y = item_bottom_in_content - container_height + SCROLL_MARGIN_PX;
            }

            new_scroll_y = new_scroll_y.clamp(0.0, max_scroll);

            if (new_scroll_y - current_scroll_y).abs() > 0.1 {
                scroll_position.y = new_scroll_y;
            }

            break;
        }
    }
}

/// Finds the `ScrollableListContainer` associated with a hovered entity: either an ancestor
/// (or self), or when hovering the sibling `ScrollbarContainer` / track / thumb / arrows.
fn find_scroll_container_for_hover(
    start: Entity,
    parent_query: &Query<&ChildOf>,
    scrollbar_query: &Query<(), With<ScrollbarContainer>>,
    scrolled_node_query: &Query<
        (
            Entity,
            &ComputedNode,
            Option<&UiGlobalTransform>,
            &Children,
            &mut ScrollPosition,
        ),
        With<ScrollableListContainer>,
    >,
) -> Option<Entity> {
    let mut current = start;
    loop {
        if scrolled_node_query.contains(current) {
            return Some(current);
        }
        if scrollbar_query.contains(current) {
            return scrolled_node_query
                .single()
                .ok()
                .map(|(entity, _, _, _, _)| entity);
        }
        current = parent_query.get(current).ok()?.parent();
    }
}

/// Updates the scroll position based on mouse wheel input when the cursor is over the list
/// (any name/text, row, badge, spacer, or background) or over its companion scrollbar
/// (track, pill, or arrow buttons).
///
/// Uses `Window::physical_cursor_position()` + `ComputedNode::contains_point()` — the same
/// geometry hit test `bevy_ui::ui_focus_system` uses for button clicks/drags — so child widgets
/// with arbitrary `Pickable` flags can never swallow mouse wheel events. Falls back to
/// `HoverMap` only when no window cursor position exists (e.g., minimal headless tests).
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_scroll_position(
    mut mouse_wheel_events: MessageReader<MouseWheel>,
    windows: Query<&Window>,
    hover_map: Res<HoverMap>,
    parent_query: Query<&ChildOf>,
    scrollbar_query: Query<(&ComputedNode, &UiGlobalTransform), With<ScrollbarContainer>>,
    scrollbar_marker_query: Query<(), With<ScrollbarContainer>>,
    item_node_query: Query<&ComputedNode, Without<ScrollableListContainer>>,
    mut scrolled_node_query: Query<
        (
            Entity,
            &ComputedNode,
            Option<&UiGlobalTransform>,
            &Children,
            &mut ScrollPosition,
        ),
        With<ScrollableListContainer>,
    >,
) {
    for mouse_wheel_event in mouse_wheel_events.read() {
        let scroll_amount = match mouse_wheel_event.unit {
            MouseScrollUnit::Line => mouse_wheel_event.y * LINE_HEIGHT_PX,
            MouseScrollUnit::Pixel => mouse_wheel_event.y,
        };

        if scroll_amount == 0.0 {
            continue;
        }

        let cursor_pos = windows
            .get(mouse_wheel_event.window)
            .ok()
            .and_then(|w| w.physical_cursor_position())
            .or_else(|| windows.iter().find_map(|w| w.physical_cursor_position()));

        let mut scrolled_entities: Vec<Entity> = Vec::new();

        if let Some(pos) = cursor_pos {
            // 1) Direct geometry hit on any ScrollableListContainer (covers all child widgets
            // regardless of their Pickable flags: text, row, badge, spacer, empty background).
            for (entity, node, global_transform, _children, _scroll_pos) in
                scrolled_node_query.iter()
            {
                if let Some(tf) = global_transform
                    && node.contains_point(*tf, pos)
                    && !scrolled_entities.contains(&entity)
                {
                    scrolled_entities.push(entity);
                }
            }

            // 2) Direct geometry hit on the companion ScrollbarContainer (track, pill, arrows).
            if scrolled_entities.is_empty()
                && scrollbar_query
                    .iter()
                    .any(|(node, tf)| node.contains_point(*tf, pos))
                && let Ok((entity, _, _, _, _)) = scrolled_node_query.single()
            {
                scrolled_entities.push(entity);
            }
        } else {
            // Fallback for headless tests without a Window cursor position.
            for (_pointer, pointer_map) in hover_map.iter() {
                for (&entity, _hit) in pointer_map.iter() {
                    if let Some(container_entity) = find_scroll_container_for_hover(
                        entity,
                        &parent_query,
                        &scrollbar_marker_query,
                        &scrolled_node_query,
                    ) && !scrolled_entities.contains(&container_entity)
                    {
                        scrolled_entities.push(container_entity);
                    }
                }
            }
        }

        for container_entity in scrolled_entities {
            if let Ok((_e, container_node, _tf, children, mut scroll_position)) =
                scrolled_node_query.get_mut(container_entity)
            {
                let (_content_height, max_scroll) =
                    compute_content_and_max_scroll(container_node, children, &item_node_query);
                scroll_position.y = (scroll_position.y - scroll_amount).clamp(0.0, max_scroll);
            }
        }
    }
}

/// Updates the scrollbar thumb position and visual state based on the current scroll position.
pub(crate) fn update_scrollbar(
    scroll_container_query: Query<
        (&ScrollPosition, &ComputedNode, &Children),
        With<ScrollableListContainer>,
    >,
    item_node_query: Query<&ComputedNode, Without<ScrollableListContainer>>,
    track_query: Query<&ComputedNode, (With<ScrollbarTrack>, Without<ScrollableListContainer>)>,
    mut thumb_query: Query<
        (&mut Node, Option<&ComputedNode>, &Children),
        (With<ScrollbarThumb>, Without<ScrollableListContainer>),
    >,
    mut thumb_image_query: Query<&mut ImageNode>,
    arrow_up_query: Query<
        (&Children, &Interaction),
        (With<ScrollbarUpArrow>, Without<ScrollbarDownArrow>),
    >,
    arrow_down_query: Query<
        (&Children, &Interaction),
        (With<ScrollbarDownArrow>, Without<ScrollbarUpArrow>),
    >,
) {
    if let Ok((scroll_position, container_node, children)) = scroll_container_query.single() {
        let scroll_y = scroll_position.y;
        let (content_height, max_scroll) =
            compute_content_and_max_scroll(container_node, children, &item_node_query);
        let has_scrollable_content = content_height > logical_height(container_node);

        if let Ok((children, interaction)) = arrow_up_query.single()
            && let Some(child) = children.first()
            && let Ok(mut image) = thumb_image_query.get_mut(*child)
        {
            let at_top = scroll_y <= 0.1;
            let is_disabled = at_top || !has_scrollable_content;

            image.color = if is_disabled {
                Color::srgba(0.5, 0.5, 0.5, 0.15)
            } else {
                match *interaction {
                    Interaction::Pressed => colors::MENU_ITEM_COLOR_ON,
                    Interaction::Hovered => colors::MENU_ITEM_COLOR_ON.with_alpha(0.8),
                    Interaction::None => Color::WHITE,
                }
            };
        }

        if let Ok((children, interaction)) = arrow_down_query.single()
            && let Some(child) = children.first()
            && let Ok(mut image) = thumb_image_query.get_mut(*child)
        {
            let at_bottom = scroll_y >= (max_scroll - 0.1).max(0.0);
            let is_disabled = at_bottom || !has_scrollable_content;

            image.color = if is_disabled {
                Color::srgba(0.5, 0.5, 0.5, 0.15)
            } else {
                match *interaction {
                    Interaction::Pressed => colors::MENU_ITEM_COLOR_ON,
                    Interaction::Hovered => colors::MENU_ITEM_COLOR_ON.with_alpha(0.8),
                    Interaction::None => Color::WHITE,
                }
            };
        }

        if let Ok((mut thumb_node, thumb_computed, children)) = thumb_query.single_mut()
            && let Ok(track_node) = track_query.single()
        {
            let track_height = logical_height(track_node);

            if has_scrollable_content {
                let thumb_height = thumb_computed
                    .map(logical_height)
                    .filter(|&h| h > 0.0)
                    .unwrap_or(DEFAULT_THUMB_HEIGHT_PX);

                let scroll_percent = if max_scroll > 0.0 {
                    (scroll_y / max_scroll).clamp(0.0, 1.0)
                } else {
                    0.0
                };

                let available_track = (track_height - thumb_height).max(0.0);
                let thumb_position = scroll_percent * available_track;
                thumb_node.top = Val::Px(thumb_position);

                if let Some(child) = children.first()
                    && let Ok(mut image) = thumb_image_query.get_mut(*child)
                {
                    image.color = Color::WHITE.with_alpha(0.6);
                }
            } else if let Some(child) = children.first()
                && let Ok(mut image) = thumb_image_query.get_mut(*child)
            {
                image.color = Color::srgba(1.0, 1.0, 1.0, 0.0);
            }
        }
    }
}

/// Handles click interactions with the scrollbar arrow buttons and left-click dragging
/// of the scrollbar thumb.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_scrollbar_interactions(
    mut scroll_container_query: Query<
        (Entity, &ComputedNode, &Children, &mut ScrollPosition),
        With<ScrollableListContainer>,
    >,
    item_node_query: Query<&ComputedNode, Without<ScrollableListContainer>>,
    track_query: Query<&ComputedNode, (With<ScrollbarTrack>, Without<ScrollableListContainer>)>,
    up_arrow_query: Query<&Interaction, (With<ScrollbarUpArrow>, Changed<Interaction>)>,
    down_arrow_query: Query<&Interaction, (With<ScrollbarDownArrow>, Changed<Interaction>)>,
    thumb_query: Query<
        (&Interaction, Option<&ComputedNode>),
        (With<ScrollbarThumb>, Without<ScrollableListContainer>),
    >,
    windows: Query<&Window>,
    mut drag_state: Local<Option<(Entity, Vec2)>>,
    mut cursor_moved_events: MessageReader<CursorMoved>,
    mouse_button_input: Res<ButtonInput<MouseButton>>,
) {
    let latest_cursor_event = cursor_moved_events.read().last().map(|e| e.position);
    let current_cursor_pos =
        latest_cursor_event.or_else(|| windows.iter().find_map(|w| w.cursor_position()));

    if let Ok(interaction) = up_arrow_query.single()
        && *interaction == Interaction::Pressed
        && let Ok((_entity, container_node, children, mut scroll_position)) =
            scroll_container_query.single_mut()
    {
        let (_content_height, max_scroll) =
            compute_content_and_max_scroll(container_node, children, &item_node_query);
        scroll_position.y = (scroll_position.y - ARROW_STEP_PX).clamp(0.0, max_scroll);
    }

    if let Ok(interaction) = down_arrow_query.single()
        && *interaction == Interaction::Pressed
        && let Ok((_entity, container_node, children, mut scroll_position)) =
            scroll_container_query.single_mut()
    {
        let (_content_height, max_scroll) =
            compute_content_and_max_scroll(container_node, children, &item_node_query);
        scroll_position.y = (scroll_position.y + ARROW_STEP_PX).clamp(0.0, max_scroll);
    }

    // Start dragging even on a stationary left-click press (no CursorMoved required on click frame).
    let thumb_pressed = thumb_query
        .single()
        .is_ok_and(|(interaction, _)| *interaction == Interaction::Pressed);
    if drag_state.is_none()
        && thumb_pressed
        && mouse_button_input.pressed(MouseButton::Left)
        && let Ok((entity, _, _, _)) = scroll_container_query.single()
        && let Some(start_pos) = current_cursor_pos
    {
        *drag_state = Some((entity, start_pos));
    }

    if let Some((entity, last_pos)) = *drag_state {
        if !mouse_button_input.pressed(MouseButton::Left) {
            *drag_state = None;
        } else if let Some(pos) = current_cursor_pos {
            let delta_y = pos.y - last_pos.y;
            if delta_y.abs() > 0.0
                && let Ok((_, container_node, children, mut scroll_position)) =
                    scroll_container_query.get_mut(entity)
            {
                let (_content_height, max_scroll) =
                    compute_content_and_max_scroll(container_node, children, &item_node_query);
                let thumb_height = thumb_query
                    .single()
                    .ok()
                    .and_then(|(_, c)| c.map(logical_height))
                    .filter(|&h| h > 0.0)
                    .unwrap_or(DEFAULT_THUMB_HEIGHT_PX);
                let available_track = track_query
                    .single()
                    .ok()
                    .map(|t| (logical_height(t) - thumb_height).max(0.0))
                    .unwrap_or(0.0);

                let scroll_delta = if available_track > 0.0 && max_scroll > 0.0 {
                    delta_y * (max_scroll / available_track)
                } else {
                    delta_y * 1.5
                };
                scroll_position.y = (scroll_position.y + scroll_delta).clamp(0.0, max_scroll);
            }
            *drag_state = Some((entity, pos));
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (
            update_scroll_position,
            update_scrollbar,
            handle_scrollbar_interactions,
            ensure_selected_item_visible,
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::picking::backend::HitData;
    use bevy::picking::pointer::PointerId;
    use bevy::window::CursorMoved;
    use unmenu_core::components::MenuRoot;

    fn make_computed(w: f32, h: f32) -> ComputedNode {
        ComputedNode {
            size: Vec2::new(w, h),
            ..Default::default()
        }
    }

    fn spawn_scroll_scene(
        app: &mut App,
        item_count: usize,
        item_height: f32,
        container_height: f32,
        track_height: f32,
        thumb_height: f32,
    ) -> (Entity, Vec<Entity>, Entity, Entity) {
        let mut item_entities = Vec::with_capacity(item_count);
        let container = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed(400.0, container_height),
                ScrollableListContainer,
                ScrollPosition::default(),
            ))
            .with_children(|parent| {
                for i in 0..item_count {
                    let e = parent
                        .spawn((
                            Node::default(),
                            make_computed(400.0, item_height),
                            MenuItemInteractive {
                                identifier: i,
                                selected: i == 0,
                            },
                        ))
                        .id();
                    item_entities.push(e);
                }
            })
            .id();

        let _track = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed(32.0, track_height),
                ScrollbarTrack,
            ))
            .id();

        let thumb = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed(32.0, thumb_height),
                ScrollbarThumb,
                Interaction::None,
            ))
            .with_children(|t| {
                t.spawn(ImageNode::default());
            })
            .id();

        (container, item_entities, _track, thumb)
    }

    fn build_test_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<HoverMap>();
        app.init_resource::<ButtonInput<MouseButton>>();
        app.init_resource::<ButtonInput<KeyCode>>();
        app.add_message::<MouseWheel>();
        app.add_message::<CursorMoved>();
        app.add_message::<KeyboardNavigate>();
        app.add_systems(
            Update,
            (
                update_scroll_position,
                update_scrollbar,
                handle_scrollbar_interactions,
                ensure_selected_item_visible,
            ),
        );
        app
    }

    #[test]
    fn mousewheel_over_child_item_scrolls_container_and_clamps() {
        let mut app = build_test_app();
        // 12 items * (40 + 2 gap) = 504px content in 200px container -> max_scroll = 304px
        let (container, items, _track, _thumb) =
            spawn_scroll_scene(&mut app, 12, 40.0, 200.0, 200.0, 48.0);

        // Hover over a *child* item (not the container itself), which is the real runtime case.
        let mut hover_map = app.world_mut().resource_mut::<HoverMap>();
        hover_map
            .entry(PointerId::Mouse)
            .or_default()
            .insert(items[2], HitData::new(Entity::PLACEHOLDER, 0.0, None, None));

        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -100.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        let y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!((y - 100.0).abs() < 1e-3, "expected scroll y=100, got {y}");

        // Scroll far past bottom -> clamps to max_scroll (304.0).
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -9999.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        let y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y - 304.0).abs() < 1e-3,
            "expected clamped max_scroll=304, got {y}"
        );

        // Scroll far past top -> clamps to 0.0.
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: 9999.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        let y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert_eq!(y, 0.0);
    }

    #[test]
    fn scrollbar_thumb_drag_moves_and_updates_thumb_position() {
        let mut app = build_test_app();
        // content = 12 * 42 = 504px, container = 200px -> max_scroll = 304px
        // track = 200px, thumb = 48px -> available_track = 152px (2px scroll per 1px drag)
        let (container, _items, _track, thumb) =
            spawn_scroll_scene(&mut app, 12, 40.0, 200.0, 200.0, 48.0);

        // Press left button on thumb with initial cursor position.
        *app.world_mut().get_mut::<Interaction>(thumb).unwrap() = Interaction::Pressed;
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut().write_message(CursorMoved {
            window: Entity::PLACEHOLDER,
            position: Vec2::new(500.0, 100.0),
            delta: None,
        });
        app.update();
        assert_eq!(app.world().get::<ScrollPosition>(container).unwrap().y, 0.0);

        // Drag down by 76px (half of 152px available track) -> scroll should be 152px (half of 304px).
        app.world_mut().write_message(CursorMoved {
            window: Entity::PLACEHOLDER,
            position: Vec2::new(500.0, 176.0),
            delta: Some(Vec2::new(0.0, 76.0)),
        });
        app.update();
        app.update(); // let update_scrollbar reflect new scroll position onto thumb.top

        let scroll_y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (scroll_y - 152.0).abs() < 1e-2,
            "expected scroll_y=152, got {scroll_y}"
        );
        let thumb_top = app.world().get::<Node>(thumb).unwrap().top;
        assert_eq!(thumb_top, Val::Px(76.0));

        // Release mouse button; further movement must NOT scroll.
        *app.world_mut().get_mut::<Interaction>(thumb).unwrap() = Interaction::None;
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.world_mut().write_message(CursorMoved {
            window: Entity::PLACEHOLDER,
            position: Vec2::new(500.0, 250.0),
            delta: Some(Vec2::new(0.0, 74.0)),
        });
        app.update();
        assert!((app.world().get::<ScrollPosition>(container).unwrap().y - 152.0).abs() < 1e-2);
    }

    fn make_computed_scaled(w: f32, h: f32, content_h: f32, scale_factor: f32) -> ComputedNode {
        ComputedNode {
            size: Vec2::new(w * scale_factor, h * scale_factor),
            content_size: Vec2::new(w * scale_factor, content_h * scale_factor),
            inverse_scale_factor: 1.0 / scale_factor,
            ..Default::default()
        }
    }

    #[test]
    fn mousewheel_over_sibling_scrollbar_container_scrolls_list() {
        let mut app = build_test_app();
        let (container, _items, _track, _thumb) =
            spawn_scroll_scene(&mut app, 12, 40.0, 200.0, 200.0, 48.0);

        // Spawn a sibling ScrollbarContainer with a track/thumb child, matching build_scrollbar_ui.
        let mut sibling_track = Entity::PLACEHOLDER;
        app.world_mut()
            .spawn((Node::default(), ScrollbarContainer))
            .with_children(|sb| {
                sibling_track = sb.spawn((Node::default(), ScrollbarTrack)).id();
            });

        let mut hover_map = app.world_mut().resource_mut::<HoverMap>();
        hover_map.entry(PointerId::Mouse).or_default().insert(
            sibling_track,
            HitData::new(Entity::PLACEHOLDER, 0.0, None, None),
        );

        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -80.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        let y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y - 80.0).abs() < 1e-3,
            "expected scroll y=80 over scrollbar track, got {y}"
        );
    }

    #[test]
    fn hidpi_scale_factor_keeps_scroll_and_thumb_in_logical_pixels() {
        let mut app = build_test_app();
        // Logical: content = 500px, container = 200px -> max_scroll = 300px
        // Logical: track = 200px, thumb = 50px -> available_track = 150px (2px scroll per 1px drag)
        // Stored as physical px at scale_factor = 2.0 (inverse_scale_factor = 0.5).
        let container = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed_scaled(400.0, 200.0, 500.0, 2.0),
                ScrollableListContainer,
                ScrollPosition::default(),
            ))
            .with_children(|parent| {
                parent.spawn((
                    Node::default(),
                    make_computed_scaled(400.0, 500.0, 500.0, 2.0),
                ));
            })
            .id();

        let _track = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed_scaled(32.0, 200.0, 200.0, 2.0),
                ScrollbarTrack,
            ))
            .id();

        let thumb = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed_scaled(32.0, 50.0, 50.0, 2.0),
                ScrollbarThumb,
                Interaction::None,
            ))
            .with_children(|t| {
                t.spawn(ImageNode::default());
            })
            .id();

        // Scroll past bottom -> must clamp to logical max_scroll (300.0), not physical (600.0).
        let mut hover_map = app.world_mut().resource_mut::<HoverMap>();
        hover_map.entry(PointerId::Mouse).or_default().insert(
            container,
            HitData::new(Entity::PLACEHOLDER, 0.0, None, None),
        );
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -9999.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        app.update();

        let scroll_y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (scroll_y - 300.0).abs() < 1e-2,
            "expected HiDPI logical max_scroll=300, got {scroll_y}"
        );
        // Thumb top must be logical available_track (150px), not physical (300px).
        let thumb_top = app.world().get::<Node>(thumb).unwrap().top;
        assert_eq!(thumb_top, Val::Px(150.0));
    }

    #[test]
    fn mousewheel_over_list_and_scrollbar_works_even_when_hover_map_is_empty() {
        let mut app = build_test_app();
        // Window is 1280x720 at scale_factor 1.0
        let mut window = Window {
            resolution: bevy::window::WindowResolution::new(1280, 720),
            ..default()
        };
        window.set_physical_cursor_position(Some(bevy::math::DVec2::new(300.0, 200.0)));
        let window_entity = app.world_mut().spawn(window).id();

        // List container centered at (300, 200) with size 400x200 -> X: [100, 500], Y: [100, 300]
        // content = 12 * 42 = 504px -> max_scroll = 304px
        let container = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed(400.0, 200.0),
                bevy::ui::UiGlobalTransform::from_xy(300.0, 200.0),
                ScrollableListContainer,
                ScrollPosition::default(),
            ))
            .with_children(|parent| {
                for i in 0..12 {
                    parent.spawn((
                        Node::default(),
                        make_computed(400.0, 40.0),
                        MenuItemInteractive {
                            identifier: i,
                            selected: i == 0,
                        },
                    ));
                }
            })
            .id();

        // Sibling ScrollbarContainer centered at (530, 200) with size 48x200 -> X: [506, 554], Y: [100, 300]
        app.world_mut().spawn((
            Node::default(),
            make_computed(48.0, 200.0),
            bevy::ui::UiGlobalTransform::from_xy(530.0, 200.0),
            ScrollbarContainer,
        ));

        // Deliberately leave HoverMap EMPTY (simulates missing/blocked picking on text, row, pill, etc.)
        assert!(app.world().resource::<HoverMap>().is_empty());

        // 1) Cursor inside list container (e.g., over text label / row / empty background) -> scrolls down
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -60.0,
            window: window_entity,
        });
        app.update();
        let y_list = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y_list - 60.0).abs() < 1e-3,
            "expected mousewheel over list with empty HoverMap to scroll to 60, got {y_list}"
        );

        // 2) Cursor over scrollbar container (track / pill / arrows) -> scrolls further down
        app.world_mut()
            .get_mut::<Window>(window_entity)
            .unwrap()
            .set_physical_cursor_position(Some(bevy::math::DVec2::new(530.0, 180.0)));
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -40.0,
            window: window_entity,
        });
        app.update();
        let y_sb = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y_sb - 100.0).abs() < 1e-3,
            "expected mousewheel over scrollbar with empty HoverMap to scroll to 100, got {y_sb}"
        );

        // 3) Cursor outside both list and scrollbar (e.g., preview pane) -> must NOT scroll
        app.world_mut()
            .get_mut::<Window>(window_entity)
            .unwrap()
            .set_physical_cursor_position(Some(bevy::math::DVec2::new(900.0, 300.0)));
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -50.0,
            window: window_entity,
        });
        app.update();
        let y_outside = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y_outside - 100.0).abs() < 1e-3,
            "expected mousewheel outside list/scrollbar not to scroll, got {y_outside}"
        );
    }

    #[test]
    fn mousewheel_over_list_with_unmapped_blocking_child_in_hover_map_still_scrolls() {
        let mut app = build_test_app();
        let mut window = Window {
            resolution: bevy::window::WindowResolution::new(1280, 720),
            ..default()
        };
        window.set_physical_cursor_position(Some(bevy::math::DVec2::new(300.0, 200.0)));
        let window_entity = app.world_mut().spawn(window).id();

        let container = app
            .world_mut()
            .spawn((
                Node::default(),
                make_computed(400.0, 200.0),
                bevy::ui::UiGlobalTransform::from_xy(300.0, 200.0),
                ScrollableListContainer,
                ScrollPosition::default(),
            ))
            .with_children(|parent| {
                for i in 0..12 {
                    parent.spawn((
                        Node::default(),
                        make_computed(400.0, 40.0),
                        MenuItemInteractive {
                            identifier: i,
                            selected: i == 0,
                        },
                    ));
                }
            })
            .id();

        // Simulate HoverMap containing some unrelated/unparented entity (e.g., detached text/overlay hit)
        let detached = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<HoverMap>()
            .entry(PointerId::Mouse)
            .or_default()
            .insert(detached, HitData::new(Entity::PLACEHOLDER, 0.0, None, None));

        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -75.0,
            window: window_entity,
        });
        app.update();
        let y = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            (y - 75.0).abs() < 1e-3,
            "expected mousewheel to scroll when cursor is over list even if HoverMap has unrelated entity, got {y}"
        );
    }

    #[test]
    fn keyboard_navigation_scrolls_and_clamps_in_shared_system() {
        let mut app = build_test_app();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<uncommon_states_core::UIContextState>();
        app.add_message::<unmenu_core::events::MenuItemSelected>();
        app.add_message::<unmenu_core::events::MenuItemClicked>();
        app.add_message::<unmenu_core::events::MenuEscapeEvent>();
        app.add_systems(Update, crate::systems::menu_keyboard_system);

        app.world_mut().spawn(MenuRoot { selected_item: 0 });
        let (container, _items, _track, _thumb) =
            spawn_scroll_scene(&mut app, 12, 40.0, 200.0, 200.0, 48.0);

        // Press ArrowDown repeatedly via real ButtonInput<KeyCode> -> menu_keyboard_system -> KeyboardNavigate.
        for _ in 0..8 {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::ArrowDown);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear_just_pressed(KeyCode::ArrowDown);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::ArrowDown);
        }
        // Allow KeyboardNavigate emitted on the last press to be consumed by ensure_selected_item_visible.
        app.update();
        let y_down = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert!(
            y_down > 0.0 && y_down <= 304.0,
            "expected ArrowDown presses to scroll within (0, 304], got {y_down}"
        );

        // Press ArrowUp repeatedly to scroll back to the top and clamp at 0.0.
        for _ in 0..8 {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::ArrowUp);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear_just_pressed(KeyCode::ArrowUp);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::ArrowUp);
        }
        app.update();
        let y_up = app.world().get::<ScrollPosition>(container).unwrap().y;
        assert_eq!(
            y_up, 0.0,
            "expected ArrowUp presses back to item 0 to clamp to 0"
        );
    }
}
