// The Browser pane's rules: what the address bar opens, where a page may
// go, and where a device viewport sits.
import { describe, expect, it } from 'vitest';
import { mayVisit, placed, urlFor } from '../src/main/browser';

describe('the browser', () => {
  it('opens web addresses, local ones over http', () => {
    expect(urlFor('example.com')).toBe('https://example.com/');
    expect(urlFor('localhost:5173')).toBe('http://localhost:5173/');
    expect(urlFor('127.0.0.1:8080/app')).toBe('http://127.0.0.1:8080/app');
    expect(urlFor('http://example.com/x')).toBe('http://example.com/x');
    expect(urlFor('file:///etc/passwd')).toBeNull();
    expect(urlFor('javascript:alert(1)')).toBeNull();
    expect(urlFor('two words')).toBeNull();
    expect(urlFor('')).toBeNull();
  });

  it('lets a page go to the web, or to the file the person opened', () => {
    expect(mayVisit('https://example.com/', null)).toBe(true);
    expect(mayVisit('file:///etc/passwd', null)).toBe(false);
    expect(mayVisit('file:///tmp/page.html', '/tmp/page.html')).toBe(true);
    expect(mayVisit('file:///tmp/other.html', '/tmp/page.html')).toBe(false);
    expect(mayVisit('chrome://settings', null)).toBe(false);
  });

  it("centres a device's size in the pane", () => {
    const pane = { x: 800, y: 100, width: 600, height: 700 };
    expect(placed(pane, 'responsive')).toEqual(pane);
    expect(placed(pane, 'mobile')).toEqual({ x: 913, y: 100, width: 375, height: 700 });
  });
});
