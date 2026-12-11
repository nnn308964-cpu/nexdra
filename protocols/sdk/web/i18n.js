// Two languages, one dictionary each. A missing key falls back to English, then to the key itself, so nothing is ever blank.
export const STRINGS = {
  en: {
    appName: "Nexdra", newChat: "New chat", conversations: "Conversations", search: "Search conversations", noConversations: "No conversations yet",
    untitled: "New conversation", placeholder: "Message Nexdra…", send: "Send", stop: "Stop", you: "You", assistant: "Nexdra",
    rename: "Rename", delete: "Delete", cancel: "Cancel", save: "Save", language: "Language", theme: "Theme", light: "Light", dark: "Dark", auto: "Automatic",
    openSidebar: "Open conversations", closeSidebar: "Close", folder: "Project folder", copy: "Copy path", copied: "Copied",
    deleteTitle: "Delete this conversation?", deleteBody: "This deletes the conversation and everything kept for it: its messages, memory, rollback copies, attachments, and the project folder Nexdra created for it. A folder you chose yourself is never deleted. It cannot be undone.",
    keepProject: "Keep the project folder", deleteNow: "Delete", deleted: "Conversation deleted",
    approvalTitle: "Permission needed", allowOnce: "Allow once", allowSession: "Allow for this session", deny: "Deny", question: "Nexdra asks", answer: "Answer",
    plan: "Plan", activity: "Activity", working: "Working…", done: "Done", failed: "Failed", cancelled: "Cancelled",
    state_COMPLETED_VERIFIED: "Completed and verified", state_COMPLETED_UNVERIFIED: "Completed, not verified", state_PARTIALLY_COMPLETED: "Partly completed", state_FAILED: "Failed", state_CANCELLED: "Cancelled",
    tokens: "tokens", steps: "steps", connecting: "Connecting…", needToken: "Open this page from the link that Nexdra printed (it ends with #token=…).", unauthorized: "The access token is not valid. Open the link printed by Nexdra again.",
    hostDown: "The Nexdra host is not running.", errorPrefix: "Error", renameFailed: "Could not rename", loadFailed: "Could not load", empty: "Ask Nexdra anything about your project, or tell it what to build.",
    hintEnter: "Enter to send, Shift+Enter for a new line", settings: "Settings", close: "Close", titleAuto: "Title made automatically", titleUser: "Title set by you",
    files: "Files", noFiles: "This project has no files yet", exportZip: "Download as ZIP", back: "Back", binaryFile: "Binary file: no preview", cutFile: "Shown only in part (the file is large)", preview: "Preview", source: "Source", filesTruncated: "Only the first 2000 files are listed",
  },
  ar: {
    appName: "نكسدرا", newChat: "محادثة جديدة", conversations: "المحادثات", search: "ابحث في المحادثات", noConversations: "لا توجد محادثات بعد",
    untitled: "محادثة جديدة", placeholder: "اكتب رسالة إلى نكسدرا…", send: "إرسال", stop: "إيقاف", you: "أنت", assistant: "نكسدرا",
    rename: "تغيير الاسم", delete: "حذف", cancel: "إلغاء", save: "حفظ", language: "اللغة", theme: "المظهر", light: "فاتح", dark: "داكن", auto: "تلقائي",
    openSidebar: "فتح المحادثات", closeSidebar: "إغلاق", folder: "مجلد المشروع", copy: "نسخ المسار", copied: "تم النسخ",
    deleteTitle: "حذف هذه المحادثة؟", deleteBody: "سيُحذف كل ما حُفظ لهذه المحادثة: رسائلها وذاكرتها ونسخ التراجع والمرفقات ومجلد المشروع الذي أنشأته نكسدرا لها. المجلد الذي اخترتَه بنفسك لا يُحذف أبداً. لا يمكن التراجع عن هذا.",
    keepProject: "احتفظ بمجلد المشروع", deleteNow: "احذف", deleted: "تم حذف المحادثة",
    approvalTitle: "مطلوب إذن", allowOnce: "اسمح مرة واحدة", allowSession: "اسمح لهذه الجلسة", deny: "ارفض", question: "نكسدرا تسأل", answer: "أجب",
    plan: "الخطة", activity: "النشاط", working: "جارٍ العمل…", done: "تم", failed: "فشل", cancelled: "أُلغي",
    state_COMPLETED_VERIFIED: "اكتمل وتم التحقق", state_COMPLETED_UNVERIFIED: "اكتمل دون تحقق", state_PARTIALLY_COMPLETED: "اكتمل جزئياً", state_FAILED: "فشل", state_CANCELLED: "أُلغي",
    tokens: "رمز", steps: "خطوات", connecting: "جارٍ الاتصال…", needToken: "افتح هذه الصفحة من الرابط الذي طبعته نكسدرا (ينتهي بـ #token=…).", unauthorized: "رمز الدخول غير صالح. افتح الرابط الذي طبعته نكسدرا من جديد.",
    hostDown: "مضيف نكسدرا لا يعمل.", errorPrefix: "خطأ", renameFailed: "تعذّر تغيير الاسم", loadFailed: "تعذّر التحميل", empty: "اسأل نكسدرا عن مشروعك، أو قل لها ماذا تبني.",
    hintEnter: "Enter للإرسال، وShift+Enter لسطر جديد", settings: "الإعدادات", close: "إغلاق", titleAuto: "العنوان أُنشئ تلقائياً", titleUser: "العنوان من اختيارك",
    files: "الملفات", noFiles: "لا توجد ملفات في هذا المشروع بعد", exportZip: "تنزيل كملف ZIP", back: "رجوع", binaryFile: "ملف ثنائي: لا توجد معاينة", cutFile: "يظهر جزء منه فقط (الملف كبير)", preview: "معاينة", source: "المصدر", filesTruncated: "تُعرض أول 2000 ملف فقط",
  },
};

export const LANGS = ["en", "ar"];
export const isRtl = (lang) => lang === "ar";

/** The text for `key` in `lang`; `{name}` placeholders are filled from `vars`. Falls back to English, then to the key. */
export function t(lang, key, vars = {}) {
  const s = (STRINGS[lang] && STRINGS[lang][key]) ?? STRINGS.en[key] ?? key;
  return s.replace(/\{(\w+)\}/g, (_, k) => (vars[k] === undefined ? "" : String(vars[k])));
}

/** The language to start in: the saved choice, else the browser's, else English. */
export function pickLanguage(saved, navigatorLanguage) {
  if (saved && LANGS.includes(saved)) return saved;
  const l = String(navigatorLanguage || "").toLowerCase();
  return l.startsWith("ar") ? "ar" : "en";
}
