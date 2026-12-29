import { describe, expect, it } from 'vitest';
import { withoutTitleLine } from '../../utils/markdown-title';

describe('withoutTitleLine', () => {
  it('leaves out the title and the blank lines after it', () => {
    expect(withoutTitleLine('# Title\n\nText\n\n# Heading\n')).toBe('Text\n\n# Heading');
    expect(withoutTitleLine('\n# Title')).toBe('');
  });

  it('keeps text that has no title', () => {
    expect(withoutTitleLine('Text\n\n# Heading')).toBe('Text\n\n# Heading');
    expect(withoutTitleLine('')).toBe('');
  });
});
