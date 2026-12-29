use bevy::prelude::*;
use bevy_asset_loader::prelude::*;

#[derive(AssetCollection, Resource, Debug, Clone)]
pub(crate) struct SummaryAssets {
    #[asset(path = "fonts/chakra_petch/ChakraPetch-SemiBold.ttf")]
    pub font_chakra_semibold: Handle<Font>,
    #[asset(path = "fonts/titillium_web/TitilliumWeb-Regular.ttf")]
    pub font_titillium_regular: Handle<Font>,
    #[asset(path = "fonts/titillium_web/TitilliumWeb-SemiBold.ttf")]
    pub font_titillium_semibold: Handle<Font>,
    #[asset(path = "fonts/victor_mono/static/VictorMono-Regular.ttf")]
    pub font_victor_mono: Handle<Font>,
    #[asset(path = "fonts/victor_mono/static/VictorMono-SemiBold.ttf")]
    pub font_victor_mono_semibold: Handle<Font>,
}
