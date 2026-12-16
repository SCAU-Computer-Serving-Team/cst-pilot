export function validateMessageLength(text: string): void {
	if (text.length > 100_000) throw new Error("消息不能超过 100000 个字符");
}
