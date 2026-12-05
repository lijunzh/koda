import { describe, expect, it } from 'vitest';
import { filePathIn } from '../src/renderer/filePath';

const folder = '/Users/me/project';

describe('a file path in the conversation', () => {
  it('is a file in the folder, relative to it', () => {
    expect(filePathIn('src/main.ts', folder)).toBe('src/main.ts');
    expect(filePathIn('README.md', folder)).toBe('README.md');
    expect(filePathIn('./docs/guide.md', folder)).toBe('docs/guide.md');
    expect(filePathIn('.gitignore', folder)).toBe('.gitignore');
    expect(filePathIn('apps/desktop/.eslintrc.json', folder)).toBe('apps/desktop/.eslintrc.json');
  });

  it('drops a line and column', () => {
    expect(filePathIn('src/main.ts:42', folder)).toBe('src/main.ts');
    expect(filePathIn('src/main.ts:42:7', folder)).toBe('src/main.ts');
  });

  it('takes an absolute path inside the folder, and refuses one outside it', () => {
    expect(filePathIn('/Users/me/project/src/main.ts', folder)).toBe('src/main.ts');
    expect(filePathIn('/Users/me/other/main.ts', folder)).toBeNull();
    expect(filePathIn('/Users/me/project-two/main.ts', folder)).toBeNull();
    expect(filePathIn('/etc/hosts.conf', null)).toBeNull();
  });

  it("isn't a command, a URL, a glob, a version or a climb out of the folder", () => {
    for (const text of [
      'npm run build',
      'git status',
      'https://example.com/a.html',
      '--force',
      'src/*.ts',
      '$HOME/a.txt',
      '0.8.8',
      'v1.2',
      '../secret.txt',
      'src/../../x.ts',
      '~/notes.md',
      'src/',
      'koda',
      'Cargo',
      'fn main()',
    ]) {
      expect(filePathIn(text, folder), text).toBeNull();
    }
  });
});
