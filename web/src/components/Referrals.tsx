/**
 * The partners to sign up with through Muara's referral links: a
 * dialog anyone can open from the top bar or the phone's menu, and the card
 * that offers them once (lib/referral). A link opens the exchange's own page in
 * a new tab, carrying the referral code and nothing about the visitor.
 */
import { For, Show, type Component } from 'solid-js';
import { Dynamic } from 'solid-js/web';
import { EXCHANGES, ExchangeLogo } from '../lib/exchanges';
import { Icon } from '../lib/icons';
import { dismissReferralCard } from '../lib/referral';
import { SPONSORS } from '../lib/sponsors';
import { tl } from '../lib/i18n';

interface Partner {
  name: string;
  Logo: Component<{ size?: number }>;
  url: string;
  /** What it is, under its name; the exchanges known by name alone have none. */
  offer?: string;
  /** A second line, for the partner the card leads with. */
  more?: string;
  /** Led with, on its own row above the rest. */
  lead?: boolean;
  /** A word on the badge beside its name. */
  badge?: string;
}

/** Nado's mark, from its site, on the black disc every exchange's mark sits on. Muara does not chart Nado, so it is not among EXCHANGES. */
function NadoLogo(props: { size?: number }) {
  return (
    <svg class="xlogo" width={props.size ?? 14} height={props.size ?? 14} viewBox="0 0 256 256" aria-hidden="true">
      <circle cx="128" cy="128" r="128" fill="#000" />
      <path
        transform="translate(28 28) scale(0.78)"
        fill="#fff"
        d="M94.28 145.77L160.64 219.18L165.81 222H181.58L184.87 218.71V192.35L182.52 186.94L142.29 141.53C132.17 130.23 124.41 119.88 109.58 117.06L111.46 110.7L101.58 111.88L92.63 140.59L94.28 145.76V145.77ZM144.88 65.3L47.94 85.77L42.76 88.83L35 102.71L36.41 107.18L59.23 120.36L64.88 121.07L124.41 108.83C139.24 105.77 152.17 104.13 162.06 92.83L167.23 98.24L171.23 89.07L150.05 66.48L144.88 65.3V65.3ZM189.82 148.82L220.4 54.7V48.59L212.4 34.94L207.7 34L184.87 47.18L181.34 51.65L162.28 109.3C157.58 123.66 152.4 135.65 157.34 150L150.05 151.65L155.93 159.66L186.04 152.83L189.81 148.83Z"
      />
    </svg>
  );
}

const exchangeLogo =
  (id: 'lighter' | 'bybit' | 'binance' | 'okx' | 'bitget' | 'blofin' | 'bingx'): Component<{ size?: number }> =>
  (p) => <ExchangeLogo exchange={EXCHANGES[id]} size={p.size} />;

const PARTNERS: readonly Partner[] = [
  {
    name: 'Lighter',
    Logo: exchangeLogo('lighter'),
    url: 'https://app.lighter.xyz/?referral=MUARA&source=muara',
    lead: true,
    badge: 'New',
  },
  {
    name: 'Nado',
    Logo: NadoLogo,
    url: 'https://app.nado.xyz?join=muara',
  },
  { name: 'Bybit', Logo: exchangeLogo('bybit'), url: 'https://www.bybitglobal.com/invite?ref=EWPZAPL&medium=referral&utm_campaign=evergreen' },
  { name: 'Binance', Logo: exchangeLogo('binance'), url: 'https://www.bmwweb.biz/referral/earn-together/refer2earn-usdc/claim?hl=en&ref=GRO_28502_YJYU6&utm_source=referral_entrance' },
  { name: 'OKX', Logo: exchangeLogo('okx'), url: 'https://okx.ac/join/XVG7SEEM' },
  { name: 'Bitget', Logo: exchangeLogo('bitget'), url: 'https://share.bitget.com/u/FX2KU6JL?clacCode=B65S309J' },
  { name: 'BloFin', Logo: exchangeLogo('blofin'), url: 'https://blofin.com/register?referral_code=4CYzt5' },
  { name: 'BingX', Logo: exchangeLogo('bingx'), url: 'https://bingxdao.com/invite/WVGO7C/' },
];

export function ReferralDialog(props: { onClose(): void }) {
  return (
    <div class="backdrop" onPointerDown={() => props.onClose()}>
      <div
        class="dialog narrow ref"
        tabIndex={-1}
        ref={(el) => queueMicrotask(() => el.focus())}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== 'Escape') return;
          e.stopPropagation();
          props.onClose();
        }}
      >
        <header>
          <span class="title">{tl('Support Muara')}</span>
          <span class="spacer" />
          <button class="x isd-x" aria-label={tl('Close')} onClick={() => props.onClose()}>
            ✕
          </button>
        </header>
        <div class="ref-body">
        <p class="ref-intro">
          {tl('Sign up through these links and Muara earns a share, at no extra cost to you — it keeps the charts free. Bybit and Binance add their new-user rewards.')}
        </p>
        <div class="ref-list">
          <For each={PARTNERS}>
            {(p) => (
              <a class="ref-row" classList={{ lead: p.lead }} href={p.url} target="_blank" rel="sponsored noopener" onClick={dismissReferralCard}>
                <Dynamic component={p.Logo} size={28} />
                <span class="who">
                  <b>
                    {p.name}
                    {p.badge && <i class="new">{p.badge}</i>}
                  </b>
                  {p.offer && <span>{p.offer}</span>}
                  {p.more && <span>{p.more}</span>}
                </span>
                <span class="go">
                  {tl('Sign up')} <Icon name="external" size={11} stroke={2} />
                </span>
              </a>
            )}
          </For>
        </div>
        <a class="ref-sponsor" href="https://github.com/sponsors/rsalianto" target="_blank" rel="noopener">
          <span class="heart" aria-hidden="true">
            ♥
          </span>
          <span class="who">
            <b>{tl('Sponsor Muara on GitHub')}</b>
            <span>{tl('Free and open source, with nothing behind a paywall. Sponsors help cover servers, tools and development time, and keep Muara moving.')}</span>
          </span>
          <span class="go">
            {tl('Sponsor')} <Icon name="external" size={11} stroke={2} />
          </span>
        </a>
        <a class="ref-sponsor trakteer" href="https://teer.id/rsalianto" target="_blank" rel="noopener">
          <span class="heart" aria-hidden="true">
            ☕
          </span>
          <span class="who">
            <b>{tl('Support Muara on Trakteer')}</b>
          </span>
          <span class="go">
            {tl('Support')} <Icon name="external" size={11} stroke={2} />
          </span>
        </a>
        <Show when={SPONSORS.length > 0}>
          <div class="ref-backers">
            <span>{tl('Supported by')}</span>
            <For each={SPONSORS}>
              {(s) => (
                <a href={s.url} target="_blank" rel="noopener">
                  {s.logo ? <img src={s.logo} alt={s.name} loading="lazy" /> : s.name}
                </a>
              )}
            </For>
          </div>
        </Show>
        </div>
        <footer>
          <span>{tl('Referral links · open in a new tab')}</span>
        </footer>
      </div>
    </div>
  );
}

export function ReferralCard() {
  return (
    <aside class="ref-card" aria-label={tl('Support Muara')}>
      <header>
        <span class="eyebrow">
          <Icon name="gift" size={12} /> {tl('Support Muara')}
        </span>
        <button class="x" aria-label={tl('Close')} onClick={dismissReferralCard}>
          <Icon name="close" size={10} stroke={2.4} />
        </button>
      </header>
      <p>{tl('Muara is free and open source, and stays that way thanks to the people who use it.')}</p>
      <a class="ref-sponsor" href="https://github.com/sponsors/rsalianto" target="_blank" rel="noopener" onClick={dismissReferralCard}>
        <span class="heart" aria-hidden="true">
          ♥
        </span>
        <span class="who">
          <b>{tl('Sponsor on GitHub')}</b>
          <span>{tl('Servers, market data and new features')}</span>
        </span>
        <Icon name="external" size={10} stroke={2} />
      </a>
      <a class="ref-sponsor trakteer" href="https://teer.id/rsalianto" target="_blank" rel="noopener" onClick={dismissReferralCard}>
        <span class="heart" aria-hidden="true">
          ☕
        </span>
        <span class="who">
          <b>{tl('Support on Trakteer')}</b>
        </span>
        <Icon name="external" size={10} stroke={2} />
      </a>
      <p class="or">{tl('Or open an account through our partners: no extra cost, with new-user rewards on Bybit and Binance.')}</p>
      <For each={PARTNERS.filter((p) => p.lead)}>
        {(p) => (
          <a class="lead" href={p.url} target="_blank" rel="sponsored noopener" onClick={dismissReferralCard}>
            <Dynamic component={p.Logo} size={24} />
            <span class="who">
              <b>
                {p.name}
                {p.badge && <i class="new">{p.badge}</i>}
              </b>
              {p.offer && <span>{p.offer}</span>}
            </span>
            <Icon name="external" size={10} stroke={2} />
          </a>
        )}
      </For>
      <div class="pair">
        <For each={PARTNERS.filter((p) => !p.lead)}>
          {(p) => (
            <a href={p.url} target="_blank" rel="sponsored noopener" onClick={dismissReferralCard}>
              <Dynamic component={p.Logo} size={18} />
              {p.name}
              <Icon name="external" size={10} stroke={2} />
            </a>
          )}
        </For>
      </div>
      <footer>
        <button class="later" onClick={dismissReferralCard}>
          {tl('Maybe later')}
        </button>
      </footer>
    </aside>
  );
}
