'use strict';

const $ = selector => document.querySelector(selector);
const strings = [...document.querySelectorAll('[data-ru]')].map(node => [node, node.textContent]);
const languages = document.querySelectorAll('.locale button');
const filters = document.querySelectorAll('[data-filter]');
let data;
let lang = 'en';
let filter = 'all';

const text = (en, ru) => lang === 'ru' ? ru : en;
const number = (value, decimals = 0) => value.toLocaleString(lang, {
  minimumFractionDigits: decimals, maximumFractionDigits: decimals
});

function element(tag, value, className) {
  const node = document.createElement(tag);
  if (value !== undefined) node.textContent = value;
  if (className) node.className = className;
  return node;
}

const reveal = new IntersectionObserver(entries => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    entry.target.classList.add('visible');
    reveal.unobserve(entry.target);
  }
});

function chart(title, delta, values, names, format, highlight) {
  const plot = element('div', undefined, 'plot');
  const heading = element('div', undefined, 'heading');
  heading.append(element('h3', title), element('span', delta, 'delta'));
  plot.append(heading);
  values.forEach((value, i) => {
    const measure = element('div', undefined, 'measure');
    measure.append(element('span', names[i]), element('b', format(value, i)));
    const track = element('div', undefined, 'track');
    const bar = element('i', undefined, i === highlight ? 'rust' : '');
    bar.style.width = `${100 * value / Math.max(...values)}%`;
    track.append(bar);
    plot.append(measure, track);
  });
  return plot;
}

function renderBenchmarks(b) {
  const builds = ['Barricade', text('Stock Java 42.23.0', 'Штатный Java 42.23.0')];
  const times = b.bootMs;
  const ram = b.privateMiB;
  const mib = value => `${number(value, 1)} MiB`;
  const speedup = number(times[1] / times[0], 1);
  const reduction = number(ram[1] / ram[0], 1);
  $('#idle').replaceChildren(
    chart(text('Cold boot', 'Холодный запуск'), text(`${speedup}× faster`, `в ${speedup} раза быстрее`), times, builds,
      (ms, i) => `${number(ms / 1000, 2)} ${text('s', 'с')}` + (i ? '' : ` (${number(ms)} ${text('ms', 'мс')})`), 0),
    chart(text('Idle private RAM · 30 s', 'Частная память · 30 с простоя'), text(`${reduction}× lower`, `в ${reduction} раза меньше`), ram, builds, mib, 0)
  );
  $('#size').textContent = `${number(b.binaryMiB, 2)} MiB`;
  $('#revision').textContent = b.commit;
  const [rust, java] = b.workingSetMiB.map(mib);
  $('#zgc').textContent = text(
    `Working set at 30 s: ${rust} for Barricade and ${java} for Java. On Windows, ZGC maps the same heap pages multiple times, inflating the working set. Private memory excludes some shared heap pages. The Java run used -Xms2g -Xmx4g.`,
    `Рабочий набор через 30 с: Barricade — ${rust}, Java — ${java}. В Windows сборщик мусора ZGC отображает одни и те же страницы памяти по нескольким адресам. Это завышает размер рабочего набора. Счётчик частной памяти не учитывает часть общей кучи. Параметры Java: -Xms2g -Xmx4g.`
  );
  const packing = [text('Before', 'Без объединения'), text('Coalesced', 'С объединением')];
  const cpu = (title, values) => chart(title, `−${number(100 * (1 - values[1] / values[0]), 1)}% CPU`, values, packing, value => `${number(value, 2)}%`, 1);
  $('#cpu').replaceChildren(cpu(text('Steady movement', 'Равномерное движение'), b.steadyCpu), cpu(text('Chunk burst', 'Массовая загрузка чанков'), b.burstCpu));
  $('#chunks').textContent = `${number(b.chunks)} / ${number(b.chunks)}`;
  $('#peak').textContent = `${b.privatePeakMiB.map(v => number(v, 1)).join('–')} MiB`;
  $('#errors').textContent = b.errors;
  $('#wan').textContent = text(
    `${b.reliable}/${b.reliable} reliable messages arrived in order with ${b.lossPercent}% simulated packet loss and reordering.`,
    `При потере ${b.lossPercent}% пакетов и перестановке датаграмм все ${b.reliable} из ${b.reliable} сообщений с гарантией доставки пришли по порядку.`
  );
}

function renderProgress() {
  const labels = { live: text('Live', 'В игре'), e2e: 'E2E', planned: text('Planned', 'В планах') };
  const badge = status => element('span', labels[status], `check-label ${status}`);
  const matrix = $('#matrix');
  const expanded = new Set([...matrix.querySelectorAll('details[open]')].map(row => row.id));
  matrix.replaceChildren();
  let matches = 0;
  data.progress.forEach(({title, checks}, index) => {
    const shown = checks.filter(([status]) => filter === 'all' || status === filter);
    if (!shown.length) return;
    matches += shown.length;
    const row = element('details');
    row.id = `topic-${index}`;
    row.open = expanded.has(row.id);
    const summary = element('summary');
    const tags = element('span', undefined, 'tags');
    for (const status of new Set(shown.map(check => check[0]))) tags.append(badge(status));
    const meter = element('span', undefined, 'meter');
    const bar = element('progress');
    bar.max = checks.length;
    bar.value = checks.filter(([status]) => status !== 'planned').length;
    bar.setAttribute('aria-label', text('Verified checks', 'Пройдено проверок'));
    meter.append(bar, `${bar.value}/${bar.max}`);
    const icon = $('.method .icon').cloneNode(true);
    summary.append(element('span', text(...title)), tags, meter, icon);
    row.append(summary);
    for (const [status, en, ru] of shown) {
      const line = element('p', undefined, 'check');
      line.append(badge(status), element('span', text(en, ru)));
      row.append(line);
    }
    matrix.append(row);
  });
  $('#matches').textContent = text(`Topics: ${matrix.childElementCount} · Checks shown: ${matches}`, `Тем: ${matrix.childElementCount} · Показано пунктов: ${matches}`);
}

function translate(next) {
  lang = next;
  document.documentElement.lang = lang;
  document.title = text('Barricade · Project Zomboid server in Rust', 'Barricade · Сервер Project Zomboid на Rust');
  for (const [node, en] of strings) node.textContent = text(en, node.dataset.ru);
  for (const button of languages) button.setAttribute('aria-pressed', button.lang === lang);
  $('#copy-result').textContent = '';
  if (!data) return;
  const c = data.coverage;
  const pct = number(100 * c.registered / c.total, 1);
  $('#ratio').textContent = text(`${pct}% registered`, `${pct}% в реестре`);
  $('#tests').title = text(`${c.ordinary} standard + ${c.native} native`, `${c.ordinary} обычных + ${c.native} с файлами игры`);
  renderBenchmarks(data.benchmarks);
  renderProgress();
}

for (const button of languages) button.addEventListener('click', () => {
  translate(button.lang);
  try { localStorage.setItem('language', lang); } catch { /* Storage is optional. */ }
});
for (const button of document.querySelectorAll('[data-filter], [data-show]')) button.addEventListener('click', () => {
  filter = button.dataset.filter || button.dataset.show;
  for (const option of filters) option.setAttribute('aria-pressed', option.dataset.filter === filter);
  if (data) renderProgress();
});

const menu = $('.menu');
function setMenu(open) {
  menu.setAttribute('aria-expanded', open);
  $('#links').classList.toggle('open', open);
}
menu.addEventListener('click', () => {
  const open = menu.getAttribute('aria-expanded') !== 'true';
  setMenu(open);
  if (open) $('#links a').focus();
});
document.addEventListener('click', event => { if (!menu.contains(event.target)) setMenu(false); });
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && $('#links').classList.contains('open')) {
    setMenu(false);
    menu.focus();
  }
});

for (const button of document.querySelectorAll('.command button')) {
  button.addEventListener('click', async () => {
    const code = button.parentElement.querySelector('code');
    const result = $('#copy-result');
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.querySelector('span').textContent = text('Copied', 'Готово');
      result.textContent = text('Copied to clipboard.', 'Команда в буфере обмена.');
      setTimeout(() => { button.querySelector('span').textContent = text('Copy', 'Копировать'); }, 1800);
    } catch {
      window.getSelection().selectAllChildren(code);
      result.textContent = text('Text selected. Use your device’s Copy command.', 'Текст выделен. Выберите «Копировать».');
    }
  });
}

try { if (localStorage.getItem('language') === 'ru') translate('ru'); } catch { /* Private browsing. */ }

async function load() {
  try {
    const response = await fetch('data.json');
    if (!response.ok) throw new Error(response.statusText);
    data = await response.json();
    const c = data.coverage;
    $('#count').textContent = c.registered;
    $('#total').textContent = `/ ${c.total}`;
    $('#arc').setAttribute('stroke-dasharray', `${100 * c.registered / c.total} 100`);
    $('#arc').classList.add('ready');
    $('#actions').textContent = c.actions;
    $('#tests').textContent = c.ordinary + c.native;
    $('#unsafe').textContent = c.unsafe;
    $('#cycles').textContent = c.cycles;
    translate(lang);
    for (const charts of document.querySelectorAll('.charts')) reveal.observe(charts);
    if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView({behavior: 'instant'});
  } catch (error) {
    $('#load-error').hidden = false;
    console.error('Barricade data:', error);
  }
}
load();
