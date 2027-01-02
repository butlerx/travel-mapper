import * as basemaps from '@protomaps/basemaps';
import maplibregl from 'maplibre-gl';
import { Protocol } from 'pmtiles';
import init, { arc_points, night_polygon, escape_html } from '../static/wasm/map_wasm.js';
import wasmUrl from '../static/wasm/map_wasm_bg.wasm';

await init({ module_or_path: wasmUrl });
maplibregl.addProtocol('pmtiles', new Protocol().tile);

const BASEMAP_URL = `${location.origin}/basemap`;
const SATELLITE_URL = 'https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}';
const NIGHT_LIGHTS_URL =
  'https://map1.vis.earthdata.nasa.gov/wmts-webmerc/VIIRS_CityLights_2012/default/GoogleMapsCompatible_Level8/{z}/{y}/{x}.jpg';
const STORAGE_KEY = 'travel-mapper-satellite';
const LIGHTS_KEY = 'travel-mapper-nightlights';

const rootStyles = getComputedStyle(document.documentElement);

export function cssVar(name: string): string {
  return rootStyles.getPropertyValue(name).trim();
}

export const typeColors: Record<string, string> = {
  air: cssVar('--color-type-air'),
  rail: cssVar('--color-type-rail'),
  boat: cssVar('--color-type-boat'),
  transport: cssVar('--color-type-transport'),
};

export { escape_html as escapeHtml };

/** Bounds around every point a line passes through, not only its two ends. */
export function boundsOf(lines: [number, number][][]): maplibregl.LngLatBounds {
  const bounds = new maplibregl.LngLatBounds();
  for (const line of lines) for (const point of line) bounds.extend(point);
  return bounds;
}

/** Say on the map itself that part of it is missing. */
export function showMapNotice(map: maplibregl.Map, text: string) {
  const notice = document.createElement('p');
  notice.className = 'map-notice';
  notice.setAttribute('role', 'status');
  notice.textContent = text;
  map.getContainer().append(notice);
}

/** Draw plain country shapes when the basemap file cannot be read. */
function watchBasemap(map: maplibregl.Map) {
  const onError = async (e: any) => {
    if (e.sourceId !== 'protomaps') return;
    map.off('error', onError);
    console.error('basemap failed to load', e.error);
    showMapNotice(map, 'The detailed basemap is not available.');
    const { countries } = await import('./countries');
    const draw = () => {
      const firstSymbol = map.getStyle().layers.find((l) => l.type === 'symbol')?.id;
      map.addSource('plain-land', { type: 'geojson', data: countries() });
      const paint = { 'fill-color': '#2b3245', 'fill-outline-color': '#475569' };
      map.addLayer({ id: 'plain-land', type: 'fill', source: 'plain-land', paint }, firstSymbol);
    };
    if (map.isStyleLoaded()) draw();
    else map.once('load', draw);
  };
  map.on('error', onError);
}

export function arcPoints(from: [number, number], to: [number, number], numPoints: number): [number, number][] {
  return arc_points(from[0], from[1], to[0], to[1], numPoints);
}

function nightPolygon(): object {
  return JSON.parse(night_polygon());
}

export function createMap(containerId: string, options?: Record<string, unknown>) {
  const styleLayers = basemaps.layers('protomaps', basemaps.namedFlavor('dark'), { lang: 'en' });

  const map = new maplibregl.Map({
    container: containerId,
    style: {
      version: 8,
      glyphs: `${BASEMAP_URL}/fonts/{fontstack}/{range}.pbf`,
      sprite: `${BASEMAP_URL}/sprites/v4/dark`,
      sources: {
        protomaps: {
          type: 'vector',
          url: `pmtiles://${BASEMAP_URL}/basemap.pmtiles`,
          attribution:
            '<a href="https://protomaps.com">Protomaps</a> &copy; <a href="https://openstreetmap.org">OpenStreetMap</a>',
        },
        satellite: {
          type: 'raster',
          tiles: [SATELLITE_URL],
          tileSize: 256,
          attribution: '&copy; Esri',
        },
        nightlights: {
          type: 'raster',
          tiles: [NIGHT_LIGHTS_URL],
          tileSize: 256,
          maxzoom: 8,
          attribution: '&copy; NASA VIIRS',
        },
      },
      layers: [
        {
          id: 'satellite-tiles',
          type: 'raster',
          source: 'satellite',
          layout: { visibility: 'none' },
        },
        ...styleLayers,
      ],
    },
    maxZoom: 18,
    renderWorldCopies: true,
    ...(options || {}),
  });
  watchBasemap(map);

  map.on('style.load', () => map.setProjection({ type: 'mercator' }));
  map.addControl(new maplibregl.NavigationControl({ visualizePitch: true }), 'top-left');
  map.addControl(new maplibregl.GlobeControl(), 'top-left');

  const ctrl = document.createElement('div');
  ctrl.className = 'maplibregl-ctrl maplibregl-ctrl-group';
  const satBtn = Object.assign(document.createElement('button'), {
    type: 'button',
    className: 'satellite-toggle-btn',
    title: 'Toggle satellite imagery',
    textContent: '\uD83D\uDEF0',
  });
  const lightsBtn = Object.assign(document.createElement('button'), {
    type: 'button',
    className: 'satellite-toggle-btn',
    title: 'Toggle city lights',
    textContent: '\uD83C\uDF03',
  });

  let satActive = false;
  let lightsActive = true;
  let opaqueIds: string[] = [];

  const applySat = () => {
    satBtn.classList.toggle('is-active', satActive);
    try {
      localStorage.setItem(STORAGE_KEY, satActive ? '1' : '0');
    } catch {}
    try {
      map.setLayoutProperty('satellite-tiles', 'visibility', satActive ? 'visible' : 'none');
      for (const id of opaqueIds) map.setLayoutProperty(id, 'visibility', satActive ? 'none' : 'visible');
    } catch {}
  };
  const applyLights = () => {
    lightsBtn.classList.toggle('is-active', lightsActive);
    try {
      localStorage.setItem(LIGHTS_KEY, lightsActive ? '1' : '0');
    } catch {}
    try {
      map.setLayoutProperty('night-lights', 'visibility', lightsActive ? 'visible' : 'none');
    } catch {}
  };

  satBtn.addEventListener('click', () => {
    satActive = !satActive;
    applySat();
  });
  lightsBtn.addEventListener('click', () => {
    lightsActive = !lightsActive;
    applyLights();
  });
  ctrl.append(satBtn, lightsBtn);
  map.addControl({ onAdd: () => ctrl, onRemove: () => {} }, 'top-left');

  map.on('load', () => {
    const layers = map.getStyle().layers;
    opaqueIds = layers
      .filter((l) => (l.type === 'fill' || l.type === 'background') && l.id !== 'satellite-tiles')
      .map((l) => l.id);
    const symbolIds = layers.filter((l) => l.type === 'symbol').map((l) => l.id);
    for (const id of symbolIds) {
      map.setPaintProperty(id, 'text-color', '#ffffff');
      map.setPaintProperty(id, 'text-halo-color', 'rgba(0,0,0,0.7)');
      map.setPaintProperty(id, 'text-halo-width', 1.5);
    }

    map.addSource('night', { type: 'geojson', data: nightPolygon() as GeoJSON.GeoJSON });
    map.addLayer({
      id: 'night-overlay',
      type: 'fill',
      source: 'night',
      paint: { 'fill-color': '#000', 'fill-opacity': 0.35 },
    });
    map.addLayer({
      id: 'night-lights',
      type: 'raster',
      source: 'nightlights',
      paint: { 'raster-opacity': 0.6 },
    });

    let lastUpdate = 0;
    const tick = (ts: number) => {
      if (ts - lastUpdate > 10000) {
        lastUpdate = ts;
        try {
          (map.getSource('night') as maplibregl.GeoJSONSource).setData(nightPolygon() as GeoJSON.GeoJSON);
        } catch {}
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);

    try {
      satActive = localStorage.getItem(STORAGE_KEY) === '1';
    } catch {}
    if (satActive) applySat();
    try {
      lightsActive = localStorage.getItem(LIGHTS_KEY) !== '0';
    } catch {}
    applyLights();
  });

  return map;
}
