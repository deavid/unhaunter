use bevy::prelude::*;
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole};

#[derive(Resource, Debug, Clone, Default)]
pub struct RoleConfig {
    pub dedicated: bool,
}

pub(crate) fn insert_roles_at_startup(role_config: Res<RoleConfig>, mut commands: Commands) {
    if role_config.dedicated {
        commands.insert_resource(AuthorityRole);
        debug!("Roles inserted: AuthorityRole (pure server)");
    } else {
        commands.insert_resource(LocalPlayerRole);
        debug!("Roles inserted: LocalPlayerRole (pure client)");
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Startup, insert_roles_at_startup);
}
