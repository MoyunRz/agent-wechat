// Icon set: one inline SVG per name. Paths are carried over verbatim from the
// Vue component so both shells render identical glyphs.

import '../styles/components/icon.css'

export type IconName =
  | 'search'
  | 'refresh'
  | 'send'
  | 'plus'
  | 'close'
  | 'check'
  | 'chevron-down'
  | 'chevron-right'
  | 'chevron-left'
  | 'pin'
  | 'mute'
  | 'checks'
  | 'users'
  | 'user'
  | 'contacts'
  | 'qr'
  | 'alert'
  | 'wifi'
  | 'wifi-off'
  | 'link'
  | 'message'
  | 'clock'
  | 'logout'
  | 'paperclip'
  | 'file'
  | 'at'
  | 'settings'
  | 'panel'
  | 'image'
  | 'video'
  | 'mic'
  | 'speaker'
  | 'voice-play'
  | 'pause'
  | 'archive'
  | 'trash'
  | 'archive-restore'
  | 'smile'
  | 'reply'
  | 'gpt'
  | 'headset'
  | 'lock'

export type IconProps = {
  name: string
  size?: number
  strokeWidth?: number
  className?: string
}

const PATHS: Record<IconName, string[]> = {
  search: ['M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14Z', 'M20 20l-4-4'],
  refresh: ['M20 11a8 8 0 1 0-2.3 6.6', 'M20 4v7h-7'],
  send: ['M21 3 10.5 13.5', 'M21 3l-6.2 18-4.3-7.5L3 9.2 21 3Z'],
  plus: ['M12 5v14', 'M5 12h14'],
  close: ['M6 6l12 12', 'M18 6 6 18'],
  check: ['M20 6 9 17l-5-5'],
  'chevron-down': ['m6 9 6 6 6-6'],
  'chevron-right': ['m9 6 6 6-6 6'],
  'chevron-left': ['m15 6-6 6 6 6'],
  pin: ['M9 3h6l-1 6 3 3v2H7v-2l3-3-1-6Z', 'M12 14v7'],
  mute: ['M4 9v6h4l5 4V5L8 9H4Z', 'm18 9-4 6', 'm14 9 4 6'],
  // Double check: the "mark all as read" button, same meaning as the read receipt.
  checks: ['M18 6 7 17l-5-5', 'm22 10-7.5 7.5L13 16'],
  users: ['M8 11a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7Z', 'M2.5 20a5.5 5.5 0 0 1 11 0', 'M16 10.5a3 3 0 1 0 0-6', 'M16.5 14.2a5.2 5.2 0 0 1 5 5.8'],
  user: ['M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z', 'M4.5 21a7.5 7.5 0 0 1 15 0'],
  contacts: ['M10 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z', 'M3 21a7 7 0 0 1 14 0', 'M17 8.5h4', 'M17 12.5h4'],
  qr: ['M4 4h6v6H4Z', 'M14 4h6v6h-6Z', 'M4 14h6v6H4Z', 'M14 14h2v2h-2Z', 'M18 14h2v6h-6v-2', 'M14 18h2'],
  alert: ['M12 3 2.7 20h18.6L12 3Z', 'M12 9v5', 'M12 17h.01'],
  wifi: ['M2.5 8.5a15 15 0 0 1 19 0', 'M6 12a10 10 0 0 1 12 0', 'M9.5 15.5a5 5 0 0 1 5 0', 'M12 19h.01'],
  'wifi-off': ['M2 4l20 16', 'M8.5 9.3A15 15 0 0 1 21.5 8.5', 'M9.5 15.5a5 5 0 0 1 5 0', 'M12 19h.01'],
  link: ['M10 13a5 5 0 0 0 7.5.5l2-2a5 5 0 0 0-7-7l-1.2 1.2', 'M14 11a5 5 0 0 0-7.5-.5l-2 2a5 5 0 0 0 7 7l1.2-1.2'],
  message: ['M21 11.5a8.5 8.5 0 0 1-8.5 8.5 9 9 0 0 1-3.9-.9L3 21l1.9-5.6A8.5 8.5 0 1 1 21 11.5Z'],
  clock: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z', 'M12 7v5l3 2'],
  logout: ['M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4', 'M16 17l5-5-5-5', 'M21 12H9'],
  paperclip: ['M21.4 11.6l-8.5 8.5a5 5 0 0 1-7-7l8.5-8.5a3.5 3.5 0 0 1 5 5l-8.5 8.5a2 2 0 0 1-2.8-2.8l7.8-7.8'],
  // Forwarded chat history: a document with a folded corner.
  file: ['M6 3h8l4 4v14H6Z', 'M14 3v4h4', 'M9 12h6', 'M9 16h6'],
  at: ['M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0Z', 'M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-3.9 7.9'],
  settings: ['M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z', 'M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.9.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.9.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.9V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z'],
  panel: ['M3 5h18v14H3Z', 'M15 5v14'],
  image: ['M3 5h18v14H3Z', 'M3 16l5-5 4 4 2-2 7 7', 'M16 9h.01'],
  video: ['M3 6h14v12H3Z', 'm17 10 4-2v8l-4-2', 'M10 9.5v5l4-2.5-4-2.5Z'],
  mic: ['M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3Z', 'M5 11a7 7 0 0 0 14 0', 'M12 18v3'],
  speaker: ['M11 5 6 9H3v6h3l5 4V5Z', 'M15.5 8.5a5 5 0 0 1 0 7', 'M18 6a9 9 0 0 1 0 12'],
  'voice-play': ['M6 6.5v11l8-5.5-8-5.5Z', 'M16 9a5 5 0 0 1 0 6', 'M19 6.5a9 9 0 0 1 0 11'],
  pause: ['M9 6v12', 'M15 6v12'],
  // Archive: lidded box.
  archive: ['M3 4h18v4H3Z', 'M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8', 'M9.5 12h5'],
  // Delete: trash can.
  trash: ['M4 7h16', 'M9 7V4h6v3', 'M6 7l1 13a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-13', 'M10 11v6', 'M14 11v6'],
  // Unarchive: box with an arrow.
  'archive-restore': ['M3 4h18v4H3Z', 'M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8', 'M12 20v-7', 'm9 15 3-3 3 3'],
  smile: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z', 'M9 10h.01', 'M15 10h.01', 'M8.5 14.5a4.5 4.5 0 0 0 7 0'],
  reply: ['m9 14-4-4 4-4', 'M5 10h9a6 6 0 0 1 6 6v4'],
  // Support agent: headset with a microphone boom. Deliberately unlike the
  // six-petal AI-chat mark.
  headset: [
    'M4 13v-1a8 8 0 0 1 16 0v1',
    'M4 13a2 2 0 0 1 2-2h1v6H6a2 2 0 0 1-2-2v-2Z',
    'M20 13a2 2 0 0 0-2-2h-1v6h1a2 2 0 0 0 2-2v-2Z',
    'M18 18v1a3 3 0 0 1-3 3h-3',
  ],
  lock: ['M6 10h12v10H6Z', 'M9 10V7a3 3 0 0 1 6 0v3'],
  // OpenAI (GPT) mark: six-petal knot, a filled logo rendered through the filled branch.
  gpt: ['M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.073zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783-2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3328a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .388.6761l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.8956zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7819a.776.776 0 0 0-.7854 0L9.409 9.2297V6.897a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0804L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.5 2.6069 1.5v3l-2.5974 1.5-2.6073-1.5z'],
}


// Filled logos (such as the GPT mark) paint with currentColor instead of stroking.
const FILLED_ICONS: ReadonlySet<string> = new Set<string>(['gpt'])

export default function Icon({ name, size = 18, strokeWidth = 1.8, className }: IconProps) {
  const filled = FILLED_ICONS.has(name)
  const paths = PATHS[name as IconName] ?? []
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill={filled ? 'currentColor' : 'none'}
      strokeWidth={strokeWidth}
      stroke={filled ? 'none' : 'currentColor'}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      {paths.map((d, index) => (
        <path key={index} d={d} />
      ))}
    </svg>
  )
}
