import type { AutoPaintModalProps } from '../AutoPaintModal';
import type { FactionModalProps } from '../FactionModal';
import { createLazyModal } from './createLazyModal';
import type { AuthModalProps } from './AuthModal';
import type { CeasefireTermsModalProps } from './CeasefireTermsModal';
import type { DiplomacyModalProps } from './DiplomacyModal';
import type { HelpModalProps } from './HelpModal';
import type { JoinFactionConfirmModalProps } from './JoinFactionConfirmModal';
import type { LogsModalProps } from './LogsModal';
import type { NotificationsModalProps } from './NotificationsModal';
import type { OnlineUsersModalProps } from './OnlineUsersModal';
import type { RankingModalProps } from './RankingModal';
import type { WarConfirmModalProps } from './WarConfirmModal';

export const LazyAuthModal = createLazyModal<AuthModalProps>(
  () => import('./AuthModal').then((m) => m.AuthModal),
  {
    errorMessage: '認証画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyDiplomacyModal = createLazyModal<DiplomacyModalProps>(
  () => import('./DiplomacyModal').then((m) => m.DiplomacyModal),
  {
    errorMessage: '世界情勢画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyRankingModal = createLazyModal<RankingModalProps>(
  () => import('./RankingModal').then((m) => m.RankingModal),
  {
    errorMessage: 'ランキング画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyLogsModal = createLazyModal<LogsModalProps>(
  () => import('./LogsModal').then((m) => m.LogsModal),
  {
    errorMessage: 'ログ画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyHelpModal = createLazyModal<HelpModalProps>(
  () => import('./HelpModal').then((m) => m.HelpModal),
  {
    errorMessage: 'ヘルプ画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyNotificationsModal = createLazyModal<NotificationsModalProps>(
  () => import('./NotificationsModal').then((m) => m.NotificationsModal),
  {
    errorMessage: '通知センターの読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyOnlineUsersModal = createLazyModal<OnlineUsersModalProps>(
  () => import('./OnlineUsersModal').then((m) => m.OnlineUsersModal),
  {
    errorMessage: 'オンライン一覧画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyWarConfirmModal = createLazyModal<WarConfirmModalProps>(
  () => import('./WarConfirmModal').then((m) => m.WarConfirmModal),
  {
    errorMessage: '開戦確認画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onCancel,
  }
);

export const LazyJoinFactionConfirmModal = createLazyModal<JoinFactionConfirmModalProps>(
  () => import('./JoinFactionConfirmModal').then((m) => m.JoinFactionConfirmModal),
  {
    errorMessage: '参加確認画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onCancel,
  }
);

export const LazyFactionModal = createLazyModal<FactionModalProps>(
  () => import('../FactionModal').then((m) => m.FactionModal),
  {
    errorMessage: '勢力画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyAutoPaintModal = createLazyModal<AutoPaintModalProps>(
  () => import('../AutoPaintModal').then((m) => m.AutoPaintModal),
  {
    errorMessage: '自動塗り画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => p.onClose,
  }
);

export const LazyCeasefireTermsModal = createLazyModal<CeasefireTermsModalProps>(
  () => import('./CeasefireTermsModal').then((m) => m.CeasefireTermsModal),
  {
    errorMessage: '停戦条件設定画面の読み込みに失敗しました。通信状況を確認してください。',
    getCloseHandler: (p) => (p.busy ? undefined : p.onClose),
  }
);
