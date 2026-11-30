// The main window's size and place: Claude's first size, then where it was
// left, while that is on a display.
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { DEFAULT_SIZE, loadState, minimumSize, openingState, readState, saveState } from '../src/main/window-state';

const laptop = { x: 0, y: 25, width: 1512, height: 920 };
const monitor = { x: 1512, y: 0, width: 2560, height: 1415 };

describe('the main window', () => {
  it('opens at Claude Code\'s size the first time, centred', () => {
    expect(DEFAULT_SIZE).toEqual({ width: 1200, height: 800 });
    expect(openingState(null, [laptop], laptop)).toEqual({
      bounds: { x: 156, y: 85, width: 1200, height: 800 },
      maximized: false,
    });
  });

  it('fits a small screen', () => {
    const small = { x: 0, y: 0, width: 1024, height: 700 };
    expect(openingState(null, [small], small).bounds).toEqual({ x: 0, y: 0, width: 1024, height: 700 });
  });

  it('opens where it was left, maximized or not, on any display', () => {
    const left = { bounds: { x: 1600, y: 40, width: 1800, height: 1200 }, maximized: true };
    expect(openingState(left, [laptop, monitor], laptop)).toEqual(left);
  });

  it('starts again at the first size when its place is on no display', () => {
    const gone = { bounds: { x: 5000, y: 40, width: 1800, height: 1200 }, maximized: false };
    expect(openingState(gone, [laptop], laptop).bounds).toEqual({ x: 156, y: 85, width: 1200, height: 800 });
  });

  it('is no smaller than Claude\'s smallest, or the smallest display', () => {
    expect(minimumSize([laptop, monitor])).toEqual({ width: 600, height: 400 });
    expect(minimumSize([{ x: 0, y: 0, width: 500, height: 380 }])).toEqual({ width: 500, height: 380 });
    const tiny = { bounds: { x: 10, y: 40, width: 200, height: 100 }, maximized: false };
    expect(openingState(tiny, [laptop], laptop).bounds).toEqual({ x: 10, y: 40, width: 600, height: 400 });
  });

  it('keeps its state in a file, and reads only a whole one', () => {
    const file = path.join(mkdtempSync(path.join(tmpdir(), 'kw-')), 'window-state.json');
    expect(loadState(file)).toBeNull();
    const state = { bounds: { x: 20, y: 30, width: 1300, height: 900 }, maximized: false };
    saveState(file, state);
    expect(loadState(file)).toEqual(state);
    writeFileSync(file, '{"bounds":{"x":1,"y":2,"width":"wide","height":9}}');
    expect(loadState(file)).toBeNull();
    writeFileSync(file, 'not json');
    expect(loadState(file)).toBeNull();
    expect(readState({ bounds: { x: 0, y: 0, width: 0, height: 10 } })).toBeNull();
  });
});
