import overview from './overview.js';
import power from './power.js';
import keyboard from './keyboard.js';
import display from './display.js';
import audio from './audio.js';
import services from './services.js';
import settings from './settings.js';
import drivers from './drivers.js';

export const PAGES = [overview, power, keyboard, display, audio, services, settings, drivers];
export const PAGE_MAP = new Map(PAGES.map((page) => [page.id, page]));
