'use strict';

const $ = selector => document.querySelector(selector);
const all = selector => [...document.querySelectorAll(selector)];
const strings = all('[data-ru]').map(node => [node, node.textContent]);
const tabs = all('[role="tab"]');
const panels = all('[role="tabpanel"]');
const motion = $('#motion');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
let lang = 'en';
let data;
let timer;
let active = 0;

const text = (en, ru) => lang === 'ru' ? ru : en;
const number = (value, digits = 0) => value.toLocaleString(lang, {
  minimumFractionDigits: digits, maximumFractionDigits: digits
});

function node(tag, value) {
  const el = document.createElement(tag);
  el.textContent = value;
  return el;
}

function selectTab(index) {
  active = index;
  tabs.forEach((tab, i) => {
    tab.setAttribute('aria-selected', i === index);
    tab.tabIndex = i === index ? 0 : -1;
    panels[i].inert = i !== index;
    panels[i].setAttribute('aria-hidden', panels[i].inert);
    panels[i].dataset.depth = (i - index + tabs.length) % tabs.length;
  });
}

function rotation(play) {
  clearInterval(timer);
  timer = play ? setInterval(() => selectTab((active + 1) % tabs.length), 6000) : null;
  motion.classList.toggle('paused', !play);
  motion.title = play ? text('Pause slideshow', 'Остановить показ') : text('Play slideshow', 'Включить показ');
  motion.setAttribute('aria-label', motion.title);
}

tabs.forEach((tab, index) => {
  tab.addEventListener('click', () => {
    rotation(false);
    selectTab(index);
  });
  tab.addEventListener('keydown', event => {
    const enabled = tabs.filter(option => !option.disabled);
    const current = enabled.indexOf(tab);
    const next = { ArrowRight: current + 1, ArrowLeft: current - 1, Home: 0, End: enabled.length - 1 }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const target = enabled[(next + enabled.length) % enabled.length];
    target.focus();
    target.click();
  });
});
motion.addEventListener('click', () => rotation(!timer));
reduced.addEventListener('change', () => rotation(false));
$('.deck').addEventListener('focusin', () => rotation(false));
$('[role="tablist"]').addEventListener('focusin', () => rotation(false));
$('a[href="#architecture"]').addEventListener('click', () => $('#architecture').click());
window.addEventListener('hashchange', () => {
  if (location.hash === '#architecture') $('#architecture').click();
});

function showCrate(button) {
  for (const option of all('.graph button')) option.setAttribute('aria-pressed', option === button);
  const name = `barricade-${button.textContent}`;
  $('#source span').textContent = name;
  $('#source').href = `https://github.com/xhthc/Barricade/tree/main/crates/${name}`;
  $('.crate-note p').textContent = text(button.dataset.en, button.dataset.ruNote);
}
for (const button of all('.graph button')) button.addEventListener('click', () => showCrate(button));

function telemetry(b) {
  const bursts = b.load.filter(run => run.burst);
  const steady = b.load.find(run => !run.burst);
  const burst = bursts.at(-1);
  const drop = ([off, on]) => node('small', `−${number(100 * (1 - on / off), 1)}%`);
  $('#cpu').replaceChildren(`${number(steady.core[1], 2)}%`, drop(steady.core));
  $('#udp').replaceChildren(number(steady.udp[1], 1), drop(steady.udp));
  $('#memory').replaceChildren(`${number(steady.private[1], 1)}–${number(burst.private[1], 1)}`, node('small', text('MiB', 'МиБ')));
  $('#errors').textContent = `${b.errors} ${text('errors', 'ошибок')}`;
  const {clients, received, requested, wan} = b.runs32;
  $('#loss').textContent = text(`WAN · ${clients} bots · ${wan.lossPercent}% loss`, `WAN · ${clients} бота · потери ${wan.lossPercent}%`);
  $('#reliable').textContent = `${received}/${requested} ${text('chunks', 'чанков')}`;

  // The plot connects measured burst runs only. X is player count, Y is % of one logical core.
  all('.chart g').forEach((group, i) => {
    const points = bursts.map(run => `${400 * (run.players - 2) / 98},${160 - run.core[i]}`);
    const path = d => {
      const el = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      el.setAttribute('d', d);
      return el;
    };
    const line = `M${points.join(' L')}`;
    group.replaceChildren(path(`${line} V160 H0Z`), path(line), path(points.map(p => `M${p}h0`).join(' ')));
    const label = $('.chart span.' + group.getAttribute('class'));
    label.style.bottom = `${100 * burst.core[i] / 160}%`;
    label.textContent = `${number(burst.core[i], 2)}%`;
  });
}

function comparison(target, title, values, format, ratio) {
  const heading = node('div', '');
  heading.className = 'line';
  heading.append(node('h3', title), node('strong', ratio));
  target.replaceChildren(heading);
  values.forEach((value, i) => {
    const row = node('div', '');
    row.className = 'measure';
    const track = node('i', '');
    track.style.setProperty('--length', `${100 * value / values[1]}%`);
    row.append(i ? text('Stock Java', 'Сервер Java') : 'Barricade', track, node('b', format(value)));
    target.append(row);
  });
}

function idleComparison(b) {
  const boot = b.bootMs;
  const ram = b.privateMiB;
  const mib = text('MiB', 'МиБ');
  const ratio = pair => `${number(pair[1] / pair[0], 1)}×`;
  const bootRatio = text(`Java: ${ratio(boot)} as long`, `Java: в ${number(boot[1] / boot[0], 1)} раза дольше`);
  const ramRatio = text(`Java: ${ratio(ram)} as much`, `Java: в ${number(ram[1] / ram[0], 1)} раза больше`);
  comparison($('#boot'), text('Cold boot', 'Холодный запуск'), boot, ms => `${number(ms / 1000, ms < 1000 ? 2 : 3)} ${text('s', 'с')}`, bootRatio);
  comparison($('#ram'), text('Idle private RAM', 'Частная память'), ram, value => `${number(value, 2)} ${mib}`, ramRatio);
  $('#binary').textContent = `${number(b.binaryMiB, 2)} ${mib}`;

  const body = $('#idle tbody');
  body.replaceChildren();
  function row(name, values, diff) {
    body.insertRow().append(node('th', name), ...values.map(value => node('td', value)), node('td', diff));
  }
  const memory = pair => pair.map(value => `${number(value, 2)} ${mib}`);
  row(text('Cold boot to ready log', 'До сообщения о готовности'), boot.map(ms => `${number(ms, 1)} ${text('ms', 'мс')}`), bootRatio);
  row(text('Private RAM · 30 s', 'Частная память · 30 с'), memory(ram), ramRatio);
  row(text('Working set · 30 s', 'Рабочий набор · 30 с'), memory(b.workingSetMiB), `${ratio(b.workingSetMiB)} *`);
  row(text('Peak working set', 'Пик рабочего набора'), memory(b.peakWorkingSetMiB), `${ratio(b.peakWorkingSetMiB)} *`);
  row(text('Release binary', 'Исполняемый файл'), [$('#binary').textContent, text('JRE + server', 'JRE и сервер')], text('N/A', 'Нет данных'));
  $('#zgc').textContent = text(
    `* Barricade ${b.commit}, --release. Java ran with -XX:+UseZGC -Xms2g -Xmx4g -nosteam. On Windows, ZGC maps the same heap pages at multiple addresses, inflating the working set. Private RAM excludes part of the shared heap. Neither counter measures the exact physical savings.`,
    `* Barricade ${b.commit}, --release. Параметры Java: -XX:+UseZGC -Xms2g -Xmx4g -nosteam. В Windows ZGC отображает одни и те же страницы кучи по нескольким адресам. Это завышает рабочий набор. Счётчик частной памяти пропускает часть общей кучи. По этим показателям нельзя точно оценить экономию физической памяти.`
  );
}

function loadComparison(b) {
  const table = $('#load');
  const unit = text('MiB', 'МиБ');
  const rows = [
    ['core', 'CPU · 1 core, %', 'CPU · одно ядро, %'],
    ['host', 'CPU · host, %', 'CPU · весь ПК, %'],
    ['private', `Peak private RAM, ${unit}`, `Пик частной памяти, ${unit}`],
    ['udp', 'UDP datagrams/s', 'Датаграмм UDP/с', 1],
    ['data', 'Data datagrams/s', 'Датаграмм с данными/с', 1],
    ['frames', 'App frames/s', 'Кадров приложения/с', 1],
    ['density', 'Frames/data datagram', 'Кадров на датаграмму', 3],
    ['p50', 'Join p50, ms', 'Вход p50, мс'],
    ['p95', 'Join p95, ms', 'Вход p95, мс'],
    ['ws', `Working set, ${unit}`, `Рабочий набор, ${unit}`],
    ['peak', `Peak working set, ${unit}`, `Пик рабочего набора, ${unit}`],
    ['sent', 'To client, MB', 'Клиенту, МБ'],
    ['received', 'To server, MB', 'Серверу, МБ']
  ];
  const scenarios = b.load.map(run => `${run.players} · ${run.burst ? text('burst', 'чанки') : text('steady', 'движение')}`);
  table.tHead.replaceChildren();
  const groups = table.tHead.insertRow();
  groups.append(node('th', text('Players · load', 'Игроки · нагрузка')));
  const modes = table.tHead.insertRow();
  modes.append(node('th', text('Coalescing', 'Объединение')));
  for (const title of scenarios) {
    const group = node('th', title);
    group.colSpan = 2;
    group.scope = 'colgroup';
    groups.append(group);
    modes.append(node('th', text('Off', 'Выкл.')), node('th', text('On', 'Вкл.')));
  }
  const body = table.tBodies[0];
  body.replaceChildren();
  for (const [key, en, ru, digits = 2] of rows) {
    const row = body.insertRow();
    row.append(node('th', text(en, ru)));
    b.load.forEach((run, i) => {
      const [off, on] = run[key];
      const first = node('td', number(off, digits));
      first.dataset.scenario = scenarios[i];
      row.append(first, node('td', number(on, digits)));
    });
  }
  const counts = b.load.map(run => number(run.chunks)).join(' / ');
  const [before, after] = b.load.find(run => run.burst && run.players === 100).p95.map(ms => number(ms, 2));
  $('#admitted').textContent = text(
    `All clients joined. Both builds delivered every requested chunk (${counts}, in scenario order). No disconnects, timeouts or errors. At 100 players, burst join p95 rose from ${before} to ${after} ms.`,
    `В обеих сборках все клиенты подключились и получили все запрошенные чанки (${counts} по порядку сценариев). Разрывов связи, тайм-аутов и ошибок не было. При загрузке чанков для 100 игроков время входа по p95 выросло со ${before} до ${after} мс.`
  );
  const {commit, clients, admitted, received, requested, soak, wan} = b.runs32;
  const delivered = `${number(received)}/${number(requested)}`;
  $('#runs32').textContent = text(
    `In both localhost runs on ${commit} (--release), ${admitted}/${clients} bots joined and received ${delivered} chunks. No disconnects, timeouts or errors.`,
    `В обоих прогонах на ${commit} (--release, localhost) подключились ${admitted}/${clients} бота и получили ${delivered} чанков. Разрывов связи, тайм-аутов и ошибок не было.`
  );
  $('#soak').textContent = text(
    `${soak.seconds} s soak. Private memory held at ${number(soak.privateMiB, 3)} MiB across three samples from ${number(soak.from, 1)} to ${number(soak.to, 1)} s (+${number(soak.driftMiB, 3)} MiB drift). The full run added ${number(soak.totalDeltaMiB, 3)} MiB. CPU averaged ${number(soak.avgCpu, 2)}% of one logical core.`,
    `За ${soak.seconds} с частная память выросла на ${number(soak.totalDeltaMiB, 3)} МиБ. В трёх замерах с ${number(soak.from, 1)} до ${number(soak.to, 1)} с она оставалась на отметке ${number(soak.privateMiB, 3)} МиБ (изменение +${number(soak.driftMiB, 3)} МиБ). Средняя нагрузка на CPU составила ${number(soak.avgCpu, 2)}% одного логического ядра.`
  );
  $('#impairment').textContent = text(
    `${wan.seconds} s WAN test. With ${wan.lossPercent}% loss and 0–${wan.jitterMs} ms jitter in each direction, the proxy dropped ${number(wan.dropped)} UDP datagrams and delayed ${number(wan.delayed)}. All requested chunks arrived.`,
    `В тесте WAN на ${wan.seconds} с задали ${wan.lossPercent}% потерь и задержку от 0 до ${wan.jitterMs} мс в каждом направлении. Прокси отбросил ${number(wan.dropped)} датаграмму UDP и задержал ещё ${number(wan.delayed)}. Все запрошенные чанки дошли до клиентов.`
  );
  $('#wan').textContent = text(
    `The relay reordered bursts and dropped 15 of 149 datagrams (${number(b.lossPercent, 1)}%, 10% target). Four reliable channels delivered ${b.reliable}/${b.reliable} messages in order per channel with no duplicate deliveries. The unreliable channel had no retransmits. A companion test confirmed in_flight == 0 after ACKs.`,
    `Ретранслятор менял порядок пакетов в группах и отбросил 15 из 149 датаграмм (${number(b.lossPercent, 1)}% при заданных 10%). На четырёх каналах с гарантией доставки все ${b.reliable} из ${b.reliable} сообщений пришли по порядку внутри каждого канала, без дубликатов. На пятом канале без гарантии доставки повторных отправок не было. Отдельный тест подтвердил in_flight == 0 после обработки подтверждений.`
  );
}

function progress() {
  const body = $('#matrix tbody');
  body.replaceChildren();
  const filter = $('[data-filter][aria-pressed="true"]').dataset.filter;
  for (const {title, checks} of data.progress) {
    for (const [status, en, ru] of checks) {
      if (filter !== 'all' && filter !== status) continue;
      const cell = node('td', '');
      const label = node('span', $(`[data-filter="${status}"]`).textContent);
      label.className = status;
      cell.append(label);
      body.insertRow().append(node('th', text(...title)), cell, node('td', text(en, ru)));
    }
  }
  $('#matches').textContent = text(`Showing ${body.rows.length} entries`, `Показано пунктов: ${body.rows.length}`);
}

for (const filter of all('[data-filter]')) filter.addEventListener('click', () => {
  for (const button of all('[data-filter]')) button.setAttribute('aria-pressed', button === filter);
  if (data) progress();
});

function translate(next) {
  lang = next;
  document.documentElement.lang = lang;
  document.title = text('Barricade · Project Zomboid multiplayer server', 'Barricade · Сервер для сетевой игры в Project Zomboid');
  $('.locale').setAttribute('aria-label', text('Language', 'Язык'));
  for (const [el, en] of strings) el.textContent = text(en, el.dataset.ru);
  for (const button of all('.locale button')) button.setAttribute('aria-pressed', button.lang === lang);
  $('#copy-result').textContent = '';
  rotation(Boolean(timer));
  showCrate($('.graph [aria-pressed="true"]'));
  if (!data) return;
  const c = data.coverage;
  const tests = c.ordinary + c.native;
  const percent = number(100 * c.registered / c.total, 1);
  $('#spec').textContent = text(
    `RakNet 4 · ${c.registered}/${c.total} opcodes · ${c.actions} actions · ${tests} tests · ${c.unsafe} unsafe`,
    `RakNet 4 · коды операций: ${c.registered}/${c.total} · ${c.actions} действия · ${tests} тестов · ${c.unsafe} unsafe`
  );
  $('#checks').textContent = text(
    `${tests}/${tests} tests passed · ${c.unsafe} unsafe blocks · ${c.cycles} crate cycles`,
    `Тесты: ${tests}/${tests} · блоков unsafe: ${c.unsafe} · циклов между крейтами: ${c.cycles}`
  );
  $('#coverage').textContent = text(
    `Build 42.23.0 bda9fe80f6, WorldVersion 253. The registry covers ${c.registered} of ${c.total} top-level opcodes (${percent}%). Two RakVoice frames and nested targets 0x0099..=0x009E count separately. Typed NetTimedAction handlers cover ${c.actions} actions. All ${tests} tests passed: ${c.ordinary} offline and ${c.native} with local game data. Live checks use stock clients. E2E tests run over UDP without a game window.`,
    `Сборка 42.23.0 bda9fe80f6, WorldVersion 253. В реестре ${c.registered} из ${c.total} кодов операций верхнего уровня (${percent}%). Отдельно учитываются два кадра RakVoice и вложенные типы целей 0x0099..=0x009E. Типизированные обработчики NetTimedAction поддерживают ${c.actions} действия. Прошли все ${tests} тестов: ${c.ordinary} без файлов игры и ${c.native} с локальными данными. В игре использовали штатные клиенты. Тесты E2E идут по UDP без запуска игры.`
  );
  $('#gates').textContent = text(
    `Six crates, ${c.unsafe} unsafe blocks, ${c.cycles} module cycles. korsai: ${c.korsai} baselined, 0 new, 0 notes. deslop-please: ${c.deslop} allowed, ok. No long-file or wide-directory findings.`,
    `Шесть крейтов, блоков unsafe: ${c.unsafe}, циклов между модулями: ${c.cycles}. У korsai ${c.korsai} записей в исходном списке, 0 новых замечаний и 0 примечаний. У deslop-please ${c.deslop} исключений, результат ok. По правилам long-file и wide-directory замечаний нет.`
  );
  telemetry(data.benchmarks);
  idleComparison(data.benchmarks);
  loadComparison(data.benchmarks);
  progress();
}

for (const button of all('.locale button')) button.addEventListener('click', () => {
  translate(button.lang);
  try { localStorage.setItem('language', lang); } catch { /* Storage is optional. */ }
});

for (const button of all('.command button')) button.addEventListener('click', async () => {
  const code = button.parentElement.querySelector('code');
  const label = button.querySelector('span');
  try {
    await navigator.clipboard.writeText(code.textContent);
    label.textContent = text('Copied', 'Готово');
    $('#copy-result').textContent = text('Copied to clipboard.', 'Команда в буфере обмена.');
    setTimeout(() => { label.textContent = text('Copy', 'Копировать'); }, 1800);
  } catch {
    window.getSelection().selectAllChildren(code);
    $('#copy-result').textContent = text('Text selected. Use your device’s Copy command.', 'Текст выделен. Выберите «Копировать».');
  }
});

async function load() {
  try { if (localStorage.getItem('language') === 'ru') lang = 'ru'; } catch { /* Storage is optional. */ }
  translate(lang);
  selectTab(location.hash === '#architecture' ? tabs.indexOf($('#architecture')) : 0);
  rotation(!reduced.matches && active === 0);
  try {
    const response = await fetch('data.json');
    if (!response.ok) throw new Error(response.statusText);
    data = await response.json();
  } catch {
    $('#load-error').hidden = false;
    for (const selector of ['#scale-tab', '#compare-tab', '#motion']) $(selector).disabled = true;
    if (active < 2) $('#stack-tab').click();
    return;
  }
  translate(lang);
  if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView();
}
load();
