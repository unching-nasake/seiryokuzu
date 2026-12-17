import { expect, it } from 'vitest';
import type { SeasonStatus } from '../../../shared/protocol';
import { HELP_TABS } from '../HelpModal';
import { filterTerms, glossary } from './tabs/GlossaryTab';

const terms = glossary({} as SeasonStatus);

it('全角半角・大小文字をそろえ、説明文も部分一致で検索する', () => {
  expect(filterTerms(terms, ' Ａｐ ')).toEqual(filterTerms(terms, 'ap'));
  expect(filterTerms(terms, 'ﾃｨｯｸ')[0].title).toContain('Tick');
  expect(filterTerms(terms, '定期実行')[0].title).toContain('Tick');
  expect(filterTerms(terms, '')).toEqual(terms);
  expect(filterTerms(terms, '見つからない例')).toEqual([]);
});

it('全7タブがあり、各用語のリンク先は該当タブの見出しに一意に存在する', () => {
  const files = import.meta.glob<string>('./tabs/*Tab.tsx', {
    query: '?raw', import: 'default', eager: true,
  });
  expect(HELP_TABS).toHaveLength(7);
  for (const { id } of HELP_TABS) {
    const file = Object.keys(files).find(path => path.toLowerCase() === './tabs/' + id + 'tab.tsx');
    expect(file).toBeDefined();
    for (const { link } of terms.filter(t => t.link.split('-')[1] === id)) {
      expect(files[file!].split('<h3 id="' + link + '">')).toHaveLength(2);
    }
  }
});
