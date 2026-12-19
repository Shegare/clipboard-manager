diesel::table! {
    text_history (id) {
        id -> BigInt,
        contents -> Binary,
        added_at -> BigInt,
        copied_at -> BigInt,
        byte_size -> BigInt,
        pinned -> Bool,
        display_order -> BigInt,
        image_bytes -> Nullable<BigInt>,
        is_file_group -> Bool,
    }
}

diesel::table! {
    history_state (id) {
        id -> Integer,
        last_selected_id -> Nullable<BigInt>,
        preview_visible -> Bool,
    }
}
