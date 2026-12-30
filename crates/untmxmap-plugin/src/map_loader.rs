use bevy::prelude::*;
use std::io::Cursor;
use untmxmap_core::assets::{tmxmap::TmxMap, tsxsheet::TsxSheet};
use untmxmap_core::resources::maps::Maps;

struct TmxMemoryReader<'a> {
    maps: &'a Res<'a, Maps>,
    tmx_assets: &'a Res<'a, Assets<TmxMap>>,
    tsx_assets: &'a Res<'a, Assets<TsxSheet>>,
}

impl<'a> tiled::ResourceReader for TmxMemoryReader<'a> {
    type Resource = Cursor<&'a [u8]>;
    type Error = std::io::Error;

    fn read_from(
        &mut self,
        path: &std::path::Path,
    ) -> std::result::Result<Self::Resource, Self::Error> {
        let Some(path) = path.to_str() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "non-UTF-8 map resource path",
            ));
        };
        trace!("Tiled - loading {path:?}");
        if let Some(map) = self.maps.maps.iter().find(|m| m.path == path) {
            let Some(map) = self.tmx_assets.get(&map.handle) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("TMX file {path:?} not loaded yet!"),
                ));
            };
            return Ok(Cursor::new(&map.bytes));
        }

        if let Some(sheet) = self.maps.sheets.iter().find(|s| s.path == path) {
            let Some(sheet) = self.tsx_assets.get(&sheet.handle) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("TSX file {path:?} not loaded yet!"),
                ));
            };
            return Ok(Cursor::new(&sheet.bytes));
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "file not found",
        ))
    }
}

pub(crate) struct UnhaunterMapLoader;

impl UnhaunterMapLoader {
    pub(crate) fn load(
        path: impl AsRef<std::path::Path>,
        maps: &Res<Maps>,
        tmx_assets: &Res<Assets<TmxMap>>,
        tsx_assets: &Res<Assets<TsxSheet>>,
    ) -> Option<tiled::Map> {
        let now = bevy_platform::time::Instant::now();
        let path_ref = path.as_ref();
        let mut loader =
            tiled::Loader::<tiled::DefaultResourceCache, TmxMemoryReader>::with_cache_and_reader(
                tiled::DefaultResourceCache::new(),
                TmxMemoryReader {
                    maps,
                    tmx_assets,
                    tsx_assets,
                },
            );
        match loader.load_tmx_map(path_ref) {
            Ok(ret) => {
                trace!("Loaded map in {:?}", now.elapsed());
                Some(ret)
            }
            Err(err) => {
                error!("Failed to load TMX map '{}': {}", path_ref.display(), err);
                None
            }
        }
    }
}
