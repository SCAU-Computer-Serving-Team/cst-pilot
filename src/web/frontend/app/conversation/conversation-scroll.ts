export const BACK_TO_BOTTOM_THRESHOLD_PX = 36;
const SCROLLABLE_EPSILON_PX = 1;

/** 计算容器视口下方尚未滚到的剩余高度（像素）。 */
export function remainingScrollBelow(scrollHeight: number, scrollTop: number, clientHeight: number): number {
	return Math.max(0, scrollHeight - scrollTop - clientHeight);
}

/** 容器存在真实纵向溢出时，用户向上滚动才允许脱离底部跟随。 */
export function canUnfollowScroll(scrollHeight: number, clientHeight: number): boolean {
	return scrollHeight - clientHeight > SCROLLABLE_EPSILON_PX;
}

/** 仅当已脱离底部跟随且下方剩余内容超过阈值（与桌面端 36px 一致）时才展示「回到底部」。 */
export function shouldShowBackToBottom(following: boolean, remainingBelowPx: number): boolean {
	return !following && remainingBelowPx > BACK_TO_BOTTOM_THRESHOLD_PX;
}
