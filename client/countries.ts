import { feature } from 'topojson-client';
import world from 'world-atlas/countries-110m.json';

/** Country shapes, with the numeric ISO 3166 code as each feature's id. */
export function countries(): GeoJSON.FeatureCollection {
  const topology = world as any;
  return feature(topology, topology.objects.countries) as unknown as GeoJSON.FeatureCollection;
}
