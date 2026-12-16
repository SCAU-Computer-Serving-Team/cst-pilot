/** 保留状态的折叠区只在首次展开后挂载。 */
export function collapseRetainsChildren(keepMounted: boolean, mounted: boolean): boolean {
	return keepMounted && mounted;
}
